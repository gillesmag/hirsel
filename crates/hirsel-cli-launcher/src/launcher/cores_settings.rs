use super::session::{Child, Launch, Mode};
use hirsel_config_schema::host_v1::CoresSettings;
use hirsel_rt_kernel::units::{CorePlan, select_core_plan};
use std::collections::BTreeMap;
use std::io::{self, Write};
use std::path::Path;
use tempfile::NamedTempFile;

pub(super) fn designate(
    command: &mut std::process::Command,
    settings: Option<&Path>,
    cores: Option<u32>,
) {
    if let Some(path) = settings {
        command.env("HIRSEL_CORES_SETTINGS", path);
        command.arg(format!(
            "--hirsel-cores={}",
            cores.expect("leased image grant")
        ));
    }
}

#[derive(Default)]
pub(super) struct Leases {
    slots: Vec<Option<usize>>,
    pool: Vec<usize>,
    spin_us: u32,
    held: BTreeMap<Child, Lease>,
}

struct Lease {
    slots: Vec<usize>,
    settings: Option<NamedTempFile>,
}

impl Leases {
    pub(super) fn new(settings: Option<&CoresSettings>) -> io::Result<Self> {
        let Some(settings) = settings.filter(|s| s.dedicated != 0) else {
            return Ok(Self::default());
        };
        let allowed = hirsel_rt_kernel::host::sys::allowed_cpus();
        let plan = select_core_plan(&allowed, settings.dedicated as usize, 0, None)
            .map_err(io::Error::other)?;
        Ok(Self::from_plan(plan, settings.spin_us))
    }

    fn from_plan(plan: CorePlan, spin_us: u32) -> Self {
        Self {
            slots: plan.dedicated_cpus,
            pool: plan.pool_cpus,
            spin_us,
            held: BTreeMap::new(),
        }
    }

    pub(super) fn reserve(
        &mut self,
        state: &Path,
        launch: &Launch,
        count: u32,
    ) -> io::Result<Option<&Path>> {
        let demand = if let Mode::Serving(_, serve) = &launch.mode {
            let ceiling = launch.core_allowances.as_ref().map_or(0, |c| c.dedicated);
            if count > ceiling || (ceiling != 0 && serve.room.pool().is_some()) {
                return Err(io::Error::other(
                    "Cores requires an approved Process room allowance",
                ));
            }
            ceiling
        } else {
            count
        };
        if demand == 0 {
            return Ok(None);
        }
        let child = launch.child();
        if self.held.contains_key(&child) {
            return Err(io::Error::other("duplicate core lease"));
        }
        let slots: Vec<_> = (0..self.slots.len())
            .filter(|i| !self.held.values().any(|lease| lease.slots.contains(i)))
            .take(demand as usize)
            .collect();
        if slots.len() != demand as usize {
            return Err(io::Error::other(
                "CoreAllowance: not enough free physical cores",
            ));
        }
        let settings = if count == 0 {
            None
        } else {
            Some(self.write_plan(state, &slots[..count as usize])?)
        };
        let lease = self.held.entry(child).or_insert(Lease { slots, settings });
        Ok(lease.settings.as_ref().map(|file| file.path()))
    }

    fn write_plan(&self, state: &Path, slots: &[usize]) -> io::Result<NamedTempFile> {
        let mut settings = NamedTempFile::new_in(state)?;
        writeln!(settings, "{}", self.spin_us)?;
        for &slot in slots {
            match self.slots[slot] {
                Some(cpu) => write!(settings, "{cpu} ")?,
                None => write!(settings, "- ")?,
            }
        }
        writeln!(settings)?;
        for cpu in &self.pool {
            write!(settings, "{cpu} ")?;
        }
        Ok(settings)
    }

    pub(super) fn release(&mut self, child: &Child) {
        if !self.held.is_empty() {
            self.held.remove(child);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::launcher::session::{Group, ResolvedRoom, ServingRoom, tests::serve_fixture};
    use hirsel_rt_kernel::units::select_core_plan_with;

    fn launch(generation: u64, dedicated: u32) -> Launch {
        let mut serve = serve_fixture(generation, None);
        serve.room = ServingRoom::Required(ResolvedRoom::Process);
        Launch {
            group: Group {
                name: "test".into(),
                incarnation: 1,
            },
            assembly: Vec::new(),
            args: Vec::new(),
            mode: Mode::Serving(generation, serve),
            recording: None,
            generation: [0; 32],
            place: None,
            seat: None,
            memory: None,
            net_allowances: None,
            core_allowances: Some(crate::operator::CoreAllowances { dedicated }),
        }
    }

    fn topology(n: usize) -> Result<CorePlan, String> {
        select_core_plan_with(
            &[1, 2, 3, 5, 6, 7],
            n,
            0,
            true,
            |c| vec![c % 4, c % 4 + 4],
            &[],
            None,
        )
    }

    #[test]
    fn disjoint_until_exit_and_reusable_after_reap() {
        let dir = tempfile::tempdir().unwrap();
        let mut host = Leases::from_plan(topology(2).unwrap(), 0);
        let old = launch(1, 1);
        let next = launch(2, 1);
        let first = host
            .reserve(dir.path(), &old, 1)
            .unwrap()
            .unwrap()
            .to_owned();
        let second = host
            .reserve(dir.path(), &next, 1)
            .unwrap()
            .unwrap()
            .to_owned();
        assert_eq!(std::fs::read_to_string(&first).unwrap(), "0\n1 \n3 7 ");
        assert_eq!(std::fs::read_to_string(&second).unwrap(), "0\n2 \n3 7 ");
        assert!(host.reserve(dir.path(), &launch(3, 1), 1).is_err());
        host.release(&old.child());
        assert!(!first.exists() && second.exists());
        let again = host.reserve(dir.path(), &launch(3, 1), 1).unwrap().unwrap();
        assert_eq!(std::fs::read_to_string(again).unwrap(), "0\n1 \n3 7 ");
    }

    #[test]
    fn warm_candidate_needs_the_entire_approved_slice_even_when_narrowed() {
        let dir = tempfile::tempdir().unwrap();
        let mut host = Leases::from_plan(topology(2).unwrap(), 50);
        let old = launch(1, 2);
        let next = launch(2, 2);
        let file = host
            .reserve(dir.path(), &old, 1)
            .unwrap()
            .unwrap()
            .to_owned();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "50\n1 \n3 7 ");
        assert!(host.reserve(dir.path(), &next, 1).is_err());
        assert!(file.exists());
        host.release(&old.child());
        assert!(host.reserve(dir.path(), &next, 1).unwrap().is_some());
    }

    #[test]
    fn no_partial_lease_or_pool_fallback() {
        let dir = tempfile::tempdir().unwrap();
        let mut host = Leases::from_plan(topology(2).unwrap(), 50);
        let mut pooled = launch(1, 1);
        pooled.mode = Mode::Serving(1, serve_fixture(1, None));
        assert!(host.reserve(dir.path(), &pooled, 1).is_err());
        assert!(host.reserve(dir.path(), &launch(1, 1), 2).is_err());
        assert!(host.reserve(dir.path(), &launch(1, 3), 3).is_err());
        assert!(
            host.reserve(dir.path(), &launch(1, 0), 0)
                .unwrap()
                .is_none()
        );
        assert!(host.held.is_empty());
        assert!(host.reserve(dir.path(), &launch(1, 2), 2).is_ok());
    }

    #[test]
    fn reject_empty_pool_sibling_overlap_and_changed_cpuset() {
        assert!(topology(3).is_err());
        assert!(topology(4).is_err());
        for (dedicated_cpus, pool_cpus) in [
            (vec![Some(1)], vec![5]),
            (vec![Some(1), Some(5)], vec![3]),
            (vec![Some(4)], vec![3]),
            (vec![Some(1)], vec![4]),
            (vec![None], vec![3]),
        ] {
            let plan = CorePlan {
                dedicated_cpus,
                pool_cpus,
            };
            assert!(
                select_core_plan_with(
                    &[1, 3, 5],
                    plan.dedicated_cpus.len(),
                    0,
                    true,
                    |c| vec![c % 4, c % 4 + 4],
                    &[],
                    Some(plan)
                )
                .is_err()
            );
        }
    }
}
