//! Scheduler and process memory admission for `hirsel test -jN`.
use super::{LaunchSpec, Ran};
use serde::{Deserialize, Serialize};
use std::io;

/// How a test request's launches may overlap: at most `jobs` at once, an
/// exclusive unit runs alone, and concurrent units' memory budgets stay within
/// the process memory cap.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Plan {
    pub jobs: usize,
    pub exclusive: Vec<bool>,
    pub memory: Vec<u64>,
    /// Hold recording slots until the corresponding rows have folded in order.
    pub ordered: bool,
}

/// The process memory cap governing this process and its test children
/// (`HIRSEL_MEMORY_LIMIT` / `RLIMIT_DATA` via `hirsel_guard::limit`).
pub(super) fn process_memory_cap() -> Option<u64> {
    hirsel_guard::limit()
}

/// Sweep worker count admitted under the process memory cap (at least 1).
pub(super) fn admitted_sweep_jobs(jobs: usize, budget: u64) -> usize {
    admitted_sweep_jobs_for(jobs, budget, process_memory_cap())
}

fn admitted_sweep_jobs_for(jobs: usize, budget: u64, cap: Option<u64>) -> usize {
    let jobs = jobs.max(1);
    let Some(cap) = cap else {
        return jobs;
    };
    if budget == 0 {
        return jobs;
    }
    let by_memory = usize::try_from(cap / budget).unwrap_or(usize::MAX).max(1);
    jobs.min(by_memory)
}

/// The stack of a thread that steps a unit: a unit builds its test there, as
/// the main thread would.
pub const UNIT_STACK: usize = 16 << 20;

/// The driver side of a test session: the launch a unit needs next, given
/// the run of its previous launch (None to start it); None once the unit is
/// done. Units step from as many threads as run at once, each unit from one
/// thread at a time.
pub trait Steps: Sync {
    fn step(&self, unit: usize, ran: Option<Result<Ran, String>>)
    -> io::Result<Option<LaunchSpec>>;
}

impl Steps for crate::test_run::session::Units {
    fn step(
        &self,
        unit: usize,
        ran: Option<Result<Ran, String>>,
    ) -> io::Result<Option<LaunchSpec>> {
        Ok(Self::step(self, unit, ran))
    }
}

/// Run every unit of `plan` to its end, handing each launch `steps` asks for
/// to `execute` (here, [`LaunchSpec::run`]): each unit on a worker of its own,
/// from its first step through its last launch, at most `jobs` at once, while
/// the sum of running units' memory budgets fits the process cap (always
/// admitting at least one when none are running), and an exclusive unit alone.
/// The first error stops starting units; the running ones end first. One-shot
/// and resident requests share this scheduler.
pub fn drive(
    plan: &Plan,
    steps: &impl Steps,
    execute: impl Fn(LaunchSpec) -> io::Result<Ran> + Sync,
) -> io::Result<()> {
    drive_with_cap(plan, process_memory_cap(), steps, execute)
}

fn drive_with_cap(
    plan: &Plan,
    cap: Option<u64>,
    steps: &impl Steps,
    execute: impl Fn(LaunchSpec) -> io::Result<Ran> + Sync,
) -> io::Result<()> {
    // A panic is a stop of this run, not of the session.
    let run = |spec: LaunchSpec| {
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| execute(spec)))
            .unwrap_or_else(|_| Err(io::Error::other("the test runner panicked")))
            .map_err(|error| error.to_string())
    };
    let work = |unit: usize| -> io::Result<()> {
        let mut ran = None;
        while let Some(spec) = steps.step(unit, ran.take())? {
            ran = Some(run(spec));
        }
        Ok(())
    };
    let cap = cap.map(u128::from);
    std::thread::scope(|scope| {
        let (done, ended) =
            std::sync::mpsc::channel::<(usize, u64, std::thread::Result<io::Result<()>>)>();
        let mut first = Ok(());
        let mut running = 0usize;
        let mut running_memory = 0u128;
        let mut retired = 0;
        let mut completed = std::collections::BTreeSet::new();
        let settle = |first: &mut io::Result<()>,
                      running: &mut usize,
                      running_memory: &mut u128,
                      retired: &mut usize,
                      completed: &mut std::collections::BTreeSet<usize>| {
            let (unit, freed, outcome) = ended.recv().expect("a running unit reports");
            *running -= 1;
            *running_memory -= u128::from(freed);
            if plan.ordered {
                completed.insert(unit);
                while completed.remove(retired) {
                    *retired += 1;
                }
            }
            match outcome {
                Err(panic) => std::panic::resume_unwind(panic),
                Ok(Err(error)) if first.is_ok() => *first = Err(error),
                Ok(_) => (),
            }
        };
        for (unit, &exclusive) in plan.exclusive.iter().enumerate() {
            let budget = plan.memory.get(unit).copied().unwrap_or(0);
            let alone = exclusive || plan.jobs <= 1;
            if alone {
                while running > 0 {
                    settle(
                        &mut first,
                        &mut running,
                        &mut running_memory,
                        &mut retired,
                        &mut completed,
                    );
                }
                if first.is_err() {
                    break;
                }
                first = work(unit);
                retired = unit + 1;
                continue;
            }
            while running > 0
                && (running >= plan.jobs
                    || (plan.ordered && unit - retired >= plan.jobs)
                    || cap.is_some_and(|cap| running_memory + u128::from(budget) > cap))
            {
                settle(
                    &mut first,
                    &mut running,
                    &mut running_memory,
                    &mut retired,
                    &mut completed,
                );
            }
            if first.is_err() {
                break;
            }
            let (done, work) = (done.clone(), &work);
            let timing = hirsel_meter::law_report::active();
            std::thread::Builder::new()
                .stack_size(UNIT_STACK)
                .spawn_scoped(scope, move || {
                    let _timing = hirsel_meter::law_report::enter(timing);
                    let ended =
                        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| work(unit)));
                    let _ = done.send((unit, budget, ended));
                })?;
            running += 1;
            running_memory += u128::from(budget);
        }
        while running > 0 {
            settle(
                &mut first,
                &mut running,
                &mut running_memory,
                &mut retired,
                &mut completed,
            );
        }
        first
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
    use std::sync::{Barrier, Mutex};
    use std::time::Duration;

    struct CallbackSteps<F: Fn(usize) + Sync>(F);

    impl<F: Fn(usize) + Sync> Steps for CallbackSteps<F> {
        fn step(
            &self,
            unit: usize,
            _ran: Option<Result<Ran, String>>,
        ) -> io::Result<Option<LaunchSpec>> {
            (self.0)(unit);
            Ok(None)
        }
    }

    #[test]
    fn recording_slots_follow_the_report_frontier() {
        let ended = AtomicUsize::new(0);
        let pair = Barrier::new(2);
        let plan = Plan {
            jobs: 2,
            exclusive: vec![false; 10],
            memory: vec![0; 10],
            ordered: true,
        };
        let steps = CallbackSteps(|unit| match unit {
            0 => {
                pair.wait();
                std::thread::sleep(Duration::from_millis(50));
                assert_eq!(ended.load(Ordering::SeqCst), 1);
                ended.fetch_add(1, Ordering::SeqCst);
            }
            1 => {
                ended.fetch_add(1, Ordering::SeqCst);
                pair.wait();
            }
            _ => {
                assert!(ended.load(Ordering::SeqCst) >= 2);
                ended.fetch_add(1, Ordering::SeqCst);
            }
        });
        drive_with_cap(&plan, None, &steps, |_| unreachable!()).unwrap();
        assert_eq!(ended.load(Ordering::SeqCst), 10);
    }

    #[test]
    fn drive_admits_concurrent_units_within_process_memory_cap() {
        const MIB: u64 = 1 << 20;
        let cap = 512 * MIB;

        // Two 320 MiB units plus an at-cap (512 MiB) and over-cap (768 MiB)
        // unit under a 512 MiB cap must serialize without deadlocking.
        let active = AtomicUsize::new(0);
        let max_active = AtomicUsize::new(0);
        let ran = Mutex::new(Vec::new());
        let plan = Plan {
            jobs: 4,
            exclusive: vec![false; 4],
            memory: vec![320 * MIB, 320 * MIB, 512 * MIB, 768 * MIB],
            ordered: false,
        };
        let steps = CallbackSteps(|unit| {
            let now = active.fetch_add(1, Ordering::SeqCst) + 1;
            max_active.fetch_max(now, Ordering::SeqCst);
            std::thread::sleep(Duration::from_millis(20));
            ran.lock().unwrap().push(unit);
            active.fetch_sub(1, Ordering::SeqCst);
        });
        drive_with_cap(&plan, Some(cap), &steps, |_| unreachable!()).unwrap();
        assert_eq!(max_active.load(Ordering::SeqCst), 1);
        assert_eq!(ran.lock().unwrap().len(), 4);

        // Two 256 MiB units fit the 512 MiB cap together and must overlap
        // (proving -j2 is preserved when the sum fits).
        let both_entered = Barrier::new(2);
        let fit = Plan {
            jobs: 2,
            exclusive: vec![false, false],
            memory: vec![256 * MIB, 256 * MIB],
            ordered: false,
        };
        let steps = CallbackSteps(|_| {
            both_entered.wait();
        });
        drive_with_cap(&fit, Some(cap), &steps, |_| unreachable!()).unwrap();

        // Mixed [200, 200, 400, 200] under 512 MiB at -j4: first two overlap
        // (400 <= 512), third (400) waits until both finish, fourth waits until
        // third finishes, and active memory never exceeds 512 MiB.
        let pair = Barrier::new(2);
        let mem_active = AtomicU64::new(0);
        let max_mem = AtomicU64::new(0);
        let mixed = Plan {
            jobs: 4,
            exclusive: vec![false; 4],
            memory: vec![200 * MIB, 200 * MIB, 400 * MIB, 200 * MIB],
            ordered: false,
        };
        let steps = CallbackSteps(|unit| {
            let budget = mixed.memory[unit];
            let now = mem_active.fetch_add(budget, Ordering::SeqCst) + budget;
            max_mem.fetch_max(now, Ordering::SeqCst);
            if unit < 2 {
                pair.wait();
            } else {
                std::thread::sleep(Duration::from_millis(20));
            }
            mem_active.fetch_sub(budget, Ordering::SeqCst);
        });
        drive_with_cap(&mixed, Some(cap), &steps, |_| unreachable!()).unwrap();
        assert_eq!(max_mem.load(Ordering::SeqCst), 400 * MIB);

        // Sweep worker admission follows the same rule.
        assert_eq!(admitted_sweep_jobs_for(4, 320 * MIB, Some(cap)), 1);
        assert_eq!(admitted_sweep_jobs_for(4, 512 * MIB, Some(cap)), 1);
        assert_eq!(admitted_sweep_jobs_for(4, 768 * MIB, Some(cap)), 1);
        assert_eq!(admitted_sweep_jobs_for(4, 256 * MIB, Some(cap)), 2);
        assert_eq!(admitted_sweep_jobs_for(4, 128 * MIB, Some(cap)), 4);
        assert_eq!(admitted_sweep_jobs_for(4, 128 * MIB, None), 4);
    }
}
