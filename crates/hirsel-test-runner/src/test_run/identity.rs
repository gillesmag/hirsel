//! What the retained native closure and its concrete launch can replay.
use super::snapshot::Leaves;
use super::{CheckedLaunch, Runner, SEED_ENV};
use hirsel_core_driver::native::{EntryDecl, EntryProvider};
use hirsel_core_driver::store::remote::verdict::Domain;
use hirsel_core_driver::test_inputs::{TestLeaf, retained_test_closure, test_launch_inputs};
use hirsel_core_driver::{CheckProduct, NativeOptions, NativeStop, Reachable};
use hirsel_core_ids::{ContentHash, DefPath};
use serde::{Deserialize, Serialize};

#[derive(Debug, Deserialize, Serialize)]
pub(super) struct Bindings {
    parameters: Vec<(String, String)>,
    mask: u64,
    root_limit: u64,
    directories: Vec<String>,
    env: Option<String>,
    foreign: std::collections::BTreeSet<String>,
}

pub(super) fn bindings(decl: &EntryDecl, options: &NativeOptions) -> Bindings {
    Bindings {
        parameters: decl
            .parameters
            .iter()
            .map(|parameter| (parameter.name.clone(), parameter.ty.clone()))
            .collect(),
        mask: options.grant_mask,
        root_limit: options.root_limit,
        directories: options
            .directories
            .iter()
            .map(|directory| {
                let read_only = hirsel_core_ids::launch::read_only_dir_path(directory);
                if std::path::Path::new(read_only.unwrap_or(directory)).is_absolute() {
                    if read_only.is_some() {
                        return "<inherited read-only directory>".into();
                    }
                    "<inherited directory>".into()
                } else {
                    directory.clone()
                }
            })
            .collect(),
        env: options
            .env_patterns
            .as_ref()
            .map(|patterns| patterns.text()),
        foreign: options.foreign_grants.clone(),
    }
}

pub(super) fn live_reason(
    product: &CheckProduct,
    decl: &EntryDecl,
    reached: &Reachable<'_>,
    options: &NativeOptions,
    runner: &Runner,
    recorded: bool,
) -> Option<&'static str> {
    if !matches!(runner, Runner::Native) {
        return Some("external runner");
    }
    if options.test_sweep.is_some() {
        return Some("refusal sweep");
    }
    if options.replay.is_some()
        || options.logical_charge_report.is_some()
        || options.recording && !recorded
    {
        return Some("requested execution evidence");
    }
    if reached.native_foreign_functions(product).next().is_some() {
        return Some("native foreign reach");
    }
    for (i, parameter) in decl.parameters.iter().enumerate() {
        match parameter.foreign_interface() {
            Some(interface) if product.contains_foreign_module(interface) => {
                continue;
            }
            Some(_) => return Some("native foreign grant"),
            None => (),
        }
        let kind = parameter.ty.strip_prefix("core@1/core/").unwrap_or("");
        let provider = options.entry_providers.get(i);
        match kind {
            "Args" => (),
            "Tasks" if granted(options, kind) => (),
            "Clock" if provider.and_then(EntryProvider::as_sim_clock).is_some() => (),
            "Random" if provider.is_some_and(EntryProvider::is_sim_random) => (),
            "Telemetry" if provider.is_some_and(EntryProvider::is_sim_telemetry) => (),
            "Dir" if provider.is_some_and(EntryProvider::is_sim_dir) => (),
            "Stdout" | "Stderr" if granted(options, kind) => {
                return Some("host output stream");
            }
            "Env" if granted(options, kind) => {
                if !options.env_patterns.as_ref().is_some_and(|patterns| {
                    patterns
                        .text()
                        .split(',')
                        .all(|pattern| pattern == SEED_ENV)
                }) {
                    return Some("caller environment grant");
                }
            }
            "Tasks" | "Stdout" | "Stderr" | "Env" => return Some("unbound entry provider"),
            _ => return Some("live entry provider"),
        }
    }
    if std::env::vars_os().any(|(name, _)| {
        let name = name.to_string_lossy();
        name.starts_with("LD_")
            || name.starts_with("DYLD_")
            || matches!(
                name.as_ref(),
                "HIRSEL_OPERATOR_FD"
                    | "HIRSEL_LAUNCH_IMAGE"
                    | "HIRSEL_PROFILE"
                    | "HIRSEL_PROFILE_MEM"
                    | "HIRSEL_UNIT_OBSERVE"
                    | "HIRSEL_TAPE_ORDER_ONLY"
                    | "HIRSEL_CAPTURE_OUTPUTS_V1"
                    | "HIRSEL_RT_RANDOM_TEST"
                    | "HIRSEL_ALLOC"
                    | "HIRSEL_UDP_MEASURE_CLOCK"
                    | "HIRSEL_TEST_METER_OUT"
                    | "HIRSEL_COVERAGE_WARM"
            )
    }) {
        return Some("ambient runtime override");
    }
    None
}

fn granted(options: &NativeOptions, kind: &str) -> bool {
    hirsel_pkg::grant::kind(kind).is_some_and(|bit| options.grant_mask & (1 << bit) != 0)
}

pub(super) fn test_key(
    test: &DefPath,
    decl: &EntryDecl,
    address: ContentHash,
    leaves: &[TestLeaf],
    foreign: &[ContentHash],
    launch: ContentHash,
    options: &NativeOptions,
    laws: bool,
) -> Result<ContentHash, NativeStop> {
    // The guest observes each task's stack reservation and the instance
    // limit its closure was specialized under. It cannot observe the runner's
    // watchdog, and a timed-out run records no pass, so no timeout enters.
    Ok(hirsel_core_driver::native::key(
        "hirsel.test-fixed-inputs.v2",
        &(
            test,
            decl,
            address,
            leaves,
            foreign,
            launch,
            hirsel_core_driver::native_entry::policy(options),
            hirsel_core_ids::launch::TEST_SCHEDULE_ENV,
            laws,
            options.stack_reserve,
            options.instance_limit as u64,
        ),
    )?)
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub(super) struct InstancePlan {
    pub inputs: Option<ContentHash>,
    pub live: Option<String>,
    /// The closure's leaves in order, by index in their snapshot's
    /// [`Leaves`]; empty outside a snapshot.
    pub leaves: Vec<u32>,
    pub bindings: ContentHash,
    pub launch: ContentHash,
    /// The verdict epoch of the host domain, from the remote's
    /// `verdict_epochs`; 0 without one.
    pub epoch: u64,
}

impl InstancePlan {
    /// The pass key of the instance of `seed`: its inputs, the seed and the
    /// verdict epoch, so a raised epoch misses every pass recorded before.
    pub(super) fn key(&self, seed: Option<u64>) -> Option<ContentHash> {
        let inputs = self.inputs?;
        let seed = seed.map(u64::to_le_bytes);
        Some(ContentHash::of_parts(
            "hirsel.test-pass.v4",
            [
                inputs.0.as_slice(),
                seed.as_ref().map_or(&[][..], |bytes| bytes.as_slice()),
                &self.epoch.to_le_bytes()[..],
            ],
        ))
    }

    /// What a pass of this plan records besides its key, unless the plan is
    /// live.
    pub(super) fn claim(&self, options: &NativeOptions) -> Option<super::cache::Claim> {
        Some(super::cache::Claim {
            config: self.inputs?,
            domain: Domain::host(options.compiler),
            epoch: self.epoch,
        })
    }
}

impl CheckedLaunch<'_> {
    pub(super) fn portable(&self, recorded: bool, laws: bool) -> bool {
        matches!(
            self.options.link,
            hirsel_core_driver::native::Link::Installed(_)
        ) && (!recorded || laws)
            && self.options.coverage.is_none()
            && self.options.test_sweep.is_none()
    }

    pub(super) fn plan(
        &self,
        product: &CheckProduct,
        test: &DefPath,
        runner: &Runner,
        laws: bool,
        recorded: bool,
        shared: Option<&mut Leaves>,
    ) -> Result<InstancePlan, NativeStop> {
        let explain = shared.is_some();
        let (decl, options, reached) = (self.decl, &self.options, &self.reached);
        let mut live =
            live_reason(product, decl, reached, options, runner, recorded).map(str::to_owned);
        let (leaves, outside) = if explain || live.is_none() {
            retained_test_closure(product, reached)?
        } else {
            (Vec::new(), None)
        };
        live = live.or(outside);
        if live.is_none() && self.isa.is_none() {
            live = Some("unsupported native CPU".into());
        }
        let bindings = hirsel_core_driver::native::key(
            "hirsel.test-bindings.v1",
            &hirsel_core_driver::native_entry::policy(options),
        )?;
        let launch = if explain || live.is_none() {
            let (launch, hirsel_launcher) = test_launch_inputs(product, reached, options)?;
            if !hirsel_launcher && live.is_none() {
                live = Some("unverified executable startup".into());
            }
            hirsel_core_driver::native::key("hirsel.test-dispatch.v1", &(launch, self.isa))?
        } else {
            ContentHash::default()
        };
        let foreign = if explain || live.is_none() {
            product.admit_test_foreign(reached, options)?
        } else {
            Vec::new()
        };
        let inputs = if live.is_none() {
            Some(test_key(
                test,
                decl,
                reached.address(test)?,
                &leaves,
                &foreign,
                launch,
                options,
                laws,
            )?)
        } else {
            None
        };
        // A snapshot needs each closure in order; overlapping closures share
        // each leaf they both reach.
        let leaves = match shared {
            Some(shared) => leaves
                .into_iter()
                .map(|leaf| shared.intern(leaf))
                .collect::<Result<_, _>>()?,
            None => Vec::new(),
        };
        let domain = Domain::host(options.compiler);
        let epoch = options
            .verdict_epochs
            .get(&domain.epoch_name())
            .copied()
            .unwrap_or(0)
            .max((options.remote.as_ref()).map_or(0, |remote| remote.epoch(&domain)));
        Ok(InstancePlan {
            inputs,
            live,
            leaves,
            bindings,
            launch,
            epoch,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hirsel_core_driver::{Backend, Driver, Meter};
    use hirsel_pkg::grant::{SimClock, SimProviders, SimRandom, SimTelemetry};

    fn check(source: &str, dir: &std::path::Path) -> std::sync::Arc<CheckProduct> {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let mut request = hirsel_core_driver::test_fixtures::source_request(
            hirsel_driver_fixtures::native_source_inputs(source, dir),
            dir,
        );
        request.entry = None;
        request.inputs.packages[1] = hirsel_core_resolve::PackageManifest::directory(
            &root.join("core/core"),
            hirsel_core_driver::package("core"),
            true,
        )
        .unwrap();
        let product = Driver::new(hirsel_compiler_id::IDENTITY)
            .check(request, &mut Meter::new(false))
            .unwrap();
        assert!(product.accepted(), "{:?}", product.diagnostics);
        product
    }

    #[test]
    fn sim_clock_and_random_live_reason_and_keys() {
        if std::env::var_os("LD_LIBRARY_PATH").is_some() {
            let mut child = std::process::Command::new(std::env::current_exe().unwrap());
            child.env_remove("LD_LIBRARY_PATH");
            hirsel_test_platform::process::run_exactly(
                child,
                "test_run::identity::tests::sim_clock_and_random_live_reason_and_keys",
            );
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let product = check(
            r#"
@test
fn uses_clock(c: Clock) -> Result[(), ()] {
    let _ = host.mono_ns(c)
    Ok(())
}
@test
fn uses_random(r: Random) -> Result[(), ()] {
    let mut b: Bytes = list.with_capacity(8)
    host.random(r, mut b)
    Ok(())
}
@test
fn uses_telemetry(_t: Telemetry, c: Clock) -> Result[(), ()] {
    let _ = host.mono_ns(c)
    Ok(())
}
@test
fn uses_dir(_d: Dir) -> Result[(), ()] {
    Ok(())
}
@test
fn uses_both(c: Clock, r: Random, _t: Tasks) -> Result[(), ()] {
    let _ = host.mono_ns(c)
    let mut b: Bytes = list.with_capacity(8)
    host.random(r, mut b)
    Ok(())
}
"#,
            dir.path(),
        );
        let base = hirsel_core_driver::test_fixtures::native_options(
            hirsel_compiler_id::IDENTITY,
            Backend::Cranelift,
            dir.path(),
        );
        let plan_for = |name: &str, options: &NativeOptions| {
            let def = DefPath::from_full(&format!("app@1/main/{name}")).unwrap();
            let checked = super::super::TestProduct(&product)
                .checked_test_launch(&def, options, None, true)
                .unwrap();
            let providers = checked.options.entry_providers.clone();
            let plan = checked
                .plan(&product, &def, &Runner::Native, false, false, None)
                .unwrap();
            (plan, providers)
        };

        // (a) Host Clock is live; SimClock fills v2's entry_providers slot and is cacheable.
        let mut host_clock = base.clone();
        host_clock.grant_mask = 1 << hirsel_pkg::grant::kind("Clock").unwrap();
        let (host_plan, host_providers) = plan_for("uses_clock", &host_clock);
        assert_eq!(host_providers, [EntryProvider::Host]);
        assert_eq!(host_plan.live.as_deref(), Some("live entry provider"));
        assert!(host_plan.inputs.is_none());

        let mut sim_clock = base.clone();
        let clock_cfg = SimClock {
            start_mono_ns: 100,
            start_wall_ms: 200,
        };
        sim_clock.sim_providers.clock = Some(clock_cfg);
        let (sim_plan, sim_providers) = plan_for("uses_clock", &sim_clock);
        assert_eq!(sim_providers, [EntryProvider::sim_clock(clock_cfg)]);
        assert_eq!(sim_plan.live, None);
        assert!(sim_plan.inputs.is_some());

        let mut sim_clock_mono = sim_clock.clone();
        sim_clock_mono.sim_providers.clock = Some(SimClock {
            start_mono_ns: 101,
            start_wall_ms: 200,
        });
        assert_ne!(
            plan_for("uses_clock", &sim_clock_mono).0.inputs,
            sim_plan.inputs
        );

        let mut sim_clock_wall = sim_clock.clone();
        sim_clock_wall.sim_providers.clock = Some(SimClock {
            start_mono_ns: 100,
            start_wall_ms: 201,
        });
        assert_ne!(
            plan_for("uses_clock", &sim_clock_wall).0.inputs,
            sim_plan.inputs
        );

        // Host Random is live; SimRandom fills v2's slot and is cacheable; distinct seeds vary key.
        let mut host_random = base.clone();
        host_random.grant_mask = 1 << hirsel_pkg::grant::kind("Random").unwrap();
        let (host_rand_plan, host_rand_providers) = plan_for("uses_random", &host_random);
        assert_eq!(host_rand_providers, [EntryProvider::Host]);
        assert_eq!(host_rand_plan.live.as_deref(), Some("live entry provider"));
        assert!(host_rand_plan.inputs.is_none());

        let mut sim_random = base.clone();
        sim_random.sim_providers.random = Some(SimRandom);
        let (sim_rand_plan, sim_rand_providers) = plan_for("uses_random", &sim_random);
        assert_eq!(sim_rand_providers, [EntryProvider::sim_random()]);
        assert_eq!(sim_rand_plan.live, None);
        assert_eq!(sim_rand_plan.key(Some(7)), sim_rand_plan.key(Some(7)));
        assert_ne!(sim_rand_plan.key(Some(7)), sim_rand_plan.key(Some(8)));
        assert_ne!(sim_rand_plan.key(Some(0)), sim_rand_plan.key(None));

        // Combined (Clock, Random, Tasks): cacheable iff both Clock and Random are Sim-bound.
        let mut both = base.clone();
        both.grant_mask = 1 << hirsel_pkg::grant::kind("Tasks").unwrap();
        both.sim_providers = SimProviders {
            clock: Some(SimClock {
                start_mono_ns: 10,
                start_wall_ms: 20,
            }),
            random: Some(SimRandom),
            telemetry: None,
        };
        let (both_plan, both_providers) = plan_for("uses_both", &both);
        assert_eq!(
            both_providers,
            [
                EntryProvider::sim_clock(SimClock {
                    start_mono_ns: 10,
                    start_wall_ms: 20,
                }),
                EntryProvider::sim_random(),
                EntryProvider::Host,
            ]
        );
        assert_eq!(both_plan.live, None);
        assert!(both_plan.inputs.is_some());

        // Tier 2 SimTelemetry: host Telemetry stays live; Sim-bound beside a SimClock
        // fills its slot and is cacheable.
        let telemetry_clock = SimClock {
            start_mono_ns: 3,
            start_wall_ms: 4,
        };
        let mut host_telemetry = base.clone();
        host_telemetry.grant_mask = 1 << hirsel_pkg::grant::kind("Telemetry").unwrap();
        host_telemetry.sim_providers.clock = Some(telemetry_clock);
        let (host_tel_plan, host_tel_providers) = plan_for("uses_telemetry", &host_telemetry);
        assert_eq!(
            host_tel_providers,
            [
                EntryProvider::Host,
                EntryProvider::sim_clock(telemetry_clock)
            ]
        );
        assert_eq!(host_tel_plan.live.as_deref(), Some("live entry provider"));
        assert!(host_tel_plan.inputs.is_none());

        let mut sim_telemetry = base.clone();
        sim_telemetry.sim_providers.clock = Some(telemetry_clock);
        sim_telemetry.sim_providers.telemetry = Some(SimTelemetry);
        let (sim_tel_plan, sim_tel_providers) = plan_for("uses_telemetry", &sim_telemetry);
        assert_eq!(
            sim_tel_providers,
            [
                EntryProvider::sim_telemetry(),
                EntryProvider::sim_clock(telemetry_clock)
            ]
        );
        assert_eq!(sim_tel_plan.live, None);
        assert!(sim_tel_plan.inputs.is_some());

        // Tier 2 SimDir: a host directory grant stays live; a SimDir slot fills the
        // parameter's binding slot and is cacheable.
        let mut host_dir = base.clone();
        host_dir.directories = vec!["work".into()];
        let (host_dir_plan, host_dir_providers) = plan_for("uses_dir", &host_dir);
        assert_eq!(host_dir_providers, [EntryProvider::Host]);
        assert_eq!(host_dir_plan.live.as_deref(), Some("live entry provider"));
        assert!(host_dir_plan.inputs.is_none());

        let mut sim_dir = base.clone();
        sim_dir.directories = vec![hirsel_core_ids::launch::SIM_DIR_SLOT.into()];
        let (sim_dir_plan, sim_dir_providers) = plan_for("uses_dir", &sim_dir);
        assert_eq!(sim_dir_providers, [EntryProvider::sim_dir()]);
        assert_eq!(sim_dir_plan.live, None);
        assert!(sim_dir_plan.inputs.is_some());

        let mut only_clock = both.clone();
        only_clock.sim_providers.random = None;
        only_clock.grant_mask |= 1 << hirsel_pkg::grant::kind("Random").unwrap();
        assert_eq!(
            plan_for("uses_both", &only_clock).0.live.as_deref(),
            Some("live entry provider")
        );
    }
}
