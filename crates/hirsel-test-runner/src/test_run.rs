use crate::property_corpus;
use hirsel_core_driver::code_store::CodeStore;
use hirsel_core_driver::entry_binding::EntryDecl;
use hirsel_core_driver::prelude::*;
use hirsel_core_driver::{CheckProduct, NativeStop, native::NativeOptions};
use hirsel_core_ids::DefPath;
use hirsel_core_ids::launch::TestSweep;
use hirsel_core_net::TEST_SIM_SEED as SEED_ENV;

mod build_grant;
mod cache;
pub mod candidate;
mod coverage;
mod failure;
mod identity;
mod launch;
pub use launch::capture;
mod laws;
pub mod link_only;
mod rebind_dir;
mod replay;
mod selection;
pub mod session;
mod sim_boundary;
pub mod sim_minimize;
mod slots;
mod snapshot;
mod streams;
mod tapes;
mod tripwires;
pub use cache::{Recorded, TestCache};
use coverage::CoverageCapture;
pub use coverage::{Flags, RunCoverage, Session, header, records};
pub use failure::{Repro, diagnostics_from_rows, write_failure_groups};
use launch::Observe;
pub use launch::{LaunchSpec, Plan, Ran, Steps, UNIT_STACK, drive};
pub(crate) use laws::LawReport;
pub use rebind_dir::{DirRebindings, DirRequests, ReboundTestDirs};
pub use selection::{instances, recorded_instances, select_tests};
pub use session::Prepare;
pub use session::TestSession;
pub use sim_minimize::SimFailureInfo;
use slots::InheritedSlots;
pub use snapshot::Snapshot;
use std::io;
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::Duration;
pub use tapes::{DEFAULT_DEBUG_REPORT_BYTES, DebugReport, REPORT_FULL, Tape};

#[derive(Clone, Debug, Default)]
pub enum Runner {
    #[default]
    Native,
    Qemu {
        emulator: std::path::PathBuf,
        sysroot: std::path::PathBuf,
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Engine {
    Eval,
    Native(hirsel_core_driver::native::Backend),
}

impl Engine {
    pub fn name(self) -> &'static str {
        match self {
            Self::Eval => "eval",
            Self::Native(hirsel_core_driver::native::Backend::Cranelift) => "cranelift",
            Self::Native(hirsel_core_driver::native::Backend::Llvm) => "llvm",
        }
    }

    pub fn list(text: &str) -> Result<Vec<Self>, String> {
        let mut engines = Vec::new();
        for word in text.split(',') {
            let engine = match word {
                "eval" => Self::Eval,
                "cranelift" => Self::Native(hirsel_core_driver::native::Backend::Cranelift),
                "llvm" => Self::Native(hirsel_core_driver::native::Backend::Llvm),
                _ => {
                    return Err(format!(
                        "unknown test engine `{word}`: choose from eval, cranelift and llvm"
                    ));
                }
            };
            if engines.contains(&engine) {
                return Err(format!("--backend names `{word}` twice"));
            }
            engines.push(engine);
        }
        Ok(engines)
    }
}

impl Runner {
    pub fn qemu(
        emulator: &std::path::Path,
        sysroot: &std::path::Path,
        target: &str,
    ) -> io::Result<Self> {
        use std::os::unix::fs::PermissionsExt;
        let emulator = std::fs::canonicalize(emulator).map_err(|e| {
            io::Error::new(
                e.kind(),
                format!("execution emulator {}: {e}", emulator.display()),
            )
        })?;
        if !emulator.is_file() || emulator.metadata()?.permissions().mode() & 0o111 == 0 {
            return Err(io::Error::other(format!(
                "execution emulator {} is not an executable file",
                emulator.display()
            )));
        }
        let sysroot = std::fs::canonicalize(sysroot).map_err(|e| {
            io::Error::new(
                e.kind(),
                format!("runtime sysroot {}: {e}", sysroot.display()),
            )
        })?;
        let interpreter = match hirsel_core_layout::Target::from_triple(target) {
            Some(hirsel_core_layout::Target::Aarch64Linux) => "lib/ld-linux-aarch64.so.1",
            Some(hirsel_core_layout::Target::X86_64Linux) => "lib64/ld-linux-x86-64.so.2",
            Some(
                hirsel_core_layout::Target::Aarch64Darwin
                | hirsel_core_layout::Target::Aarch64Ios
                | hirsel_core_layout::Target::Aarch64IosSim,
            )
            | None => {
                return Err(io::Error::other(format!(
                    "no emulated execution for target {target}"
                )));
            }
        };
        if !sysroot.is_dir() || !sysroot.join(interpreter).is_file() {
            return Err(io::Error::other(format!(
                "runtime sysroot {} has no {interpreter}",
                sysroot.display()
            )));
        }
        Ok(Self::Qemu { emulator, sysroot })
    }

    pub fn command(&self, executable: &std::path::Path) -> io::Result<Command> {
        Ok(match self {
            Self::Native => hirsel_launch::command(executable)?,
            Self::Qemu { emulator, sysroot } => {
                #[expect(
                    clippy::disallowed_methods,
                    reason = "the emulator runs a test in the caller's own session, as a native run does"
                )]
                let mut command = Command::new(emulator);
                command.arg("-L").arg(sysroot).arg(executable);
                command
            }
        })
    }

    pub fn test_command(&self, executable: &Path) -> io::Result<Command> {
        let mut command = self.command(executable)?;
        // Tests are standalone runs. A place launcher owns its descriptor
        // numbers, parent PID, scratch path, Store, asset tree, socket activation and tape.
        for name in [
            hirsel_core_ids::launch::STORE_ENV,
            hirsel_core_ids::launch::ASSETS_ENV,
            "HIRSEL_HOST_PID",
            "HIRSEL_CONTROL_FD",
            "HIRSEL_HOST_CONTROL_FD",
            "HIRSEL_SCRATCH",
            "LISTEN_PID",
            "LISTEN_FDS",
            "LISTEN_FDNAMES",
            "LISTEN_PIDFDID",
            "HIRSEL_RECORD",
            "HIRSEL_RECORD_ID",
            "HIRSEL_LAWS",
            coverage::ENV,
            SEED_ENV,
            hirsel_core_ids::launch::TEST_SCHEDULE_ENV,
            hirsel_core_ids::launch::TEST_SIM_SKEW_ENV,
            hirsel_core_ids::launch::TEST_SIM_STRATEGY_ENV,
            hirsel_core_ids::launch::TEST_SIM_CAPTURE_ENV,
            hirsel_core_ids::launch::TEST_SIM_SCRIPT_ENV,
            hirsel_core_ids::launch::TEST_MANIFEST_GRANTS_ENV,
            hirsel_core_ids::launch::TEST_ADMISSION_REPORT_ENV,
            hirsel_core_ids::launch::TEST_ADMISSION_ORDINAL_ENV,
            hirsel_core_ids::launch::TEST_IO_REPORT_ENV,
            hirsel_core_ids::launch::TEST_IO_ORDINAL_ENV,
            hirsel_core_net::secret_rights::SECRET_RIGHTS_ENV,
            hirsel_observation_format::outcome::OUTCOME_FD_ENV,
            property_corpus::ENV,
        ] {
            command.env_remove(name);
        }
        Ok(command)
    }
}

pub(crate) const SIM_OUTSIDE_WAIT: &str = "SimOutsideWait";
pub(crate) const SIM_CAPTURE_OUTSIDE_WAIT: &str = "outside-wait";

#[derive(Debug)]
pub struct TestOutcome {
    pub definition: DefPath,
    pub output: Output,
    pub timed_out: bool,
    pub wall_time: Duration,
    pub(crate) corpus: Option<&'static str>,
    pub(crate) laws: LawReport,
    pub(crate) coverage: RunCoverage,
    pub recorded: Option<Recorded>,
    pub(crate) tape: Option<Tape>,
    pub(crate) sweep_failure: Option<launch::sweep::Failure>,
    pub(crate) outcome_record: Option<Vec<u8>>,
    pub sim: Option<SimFailureInfo>,
    pub host_nondeterministic: bool,
}

impl TestOutcome {
    pub fn passed(&self) -> bool {
        !self.timed_out
            && self.output.status.success()
            && self.recorded.is_none()
            && self.sweep_failure.is_none()
            && self.unobserved_laws().is_none()
    }

    pub fn is_sim_outside_wait(&self) -> bool {
        !self.timed_out
            && self.output.status.code() == Some(102)
            && matches!(
                self.outcome_record
                    .as_deref()
                    .and_then(hirsel_observation_format::outcome::decode),
                Some(hirsel_observation_format::outcome::OutcomeRecord::RunStop { name })
                    if name == SIM_OUTSIDE_WAIT
            )
    }

    pub fn incomplete(&self) -> bool {
        self.is_sim_outside_wait()
    }

    pub fn unobserved_laws(&self) -> Option<&str> {
        match &self.laws {
            LawReport::Unobserved(cause) => Some(cause),
            _ => None,
        }
    }

    pub fn nondeterminism(&self) -> Option<String> {
        failure::contradiction(self)
    }

    pub fn sweep_failure(&self) -> Option<(TestSweep, Option<usize>, Option<&str>)> {
        self.sweep_failure
            .as_ref()
            .map(|failure| (failure.sweep, failure.ordinal, failure.problem.as_deref()))
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Source {
    Cached,
    Executed,
}

impl Source {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Cached => "cached",
            Self::Executed => "executed",
        }
    }
}

pub(crate) use sim_boundary::grant_parameters;

pub fn affinity_jobs() -> io::Result<NonZeroUsize> {
    hirsel_host_tools::available_cpus()
}

enum Published {
    Ready(hirsel_core_driver::native::recipe_build::Publication),
    Stored(hirsel_core_ids::ContentHash, CodeStore),
}

#[derive(Default)]
pub(crate) struct StagedBatch {
    recipes: Option<CodeStore>,
    objects: hirsel_core_driver::native::StagedObjects,
}

struct ReleaseLaunch {
    publication: Published,
    options: NativeOptions,
    counters: hirsel_core_driver::reach::ReachCounters,
    library: Option<PathBuf>,
    grant_lines: Vec<String>,
}

impl ReleaseLaunch {
    /// A test recipe is published at the default allowance because a recipe always
    /// names one; the test image links the run's own allowance so an omitted one stays omitted.
    fn assemble(self) -> Result<hirsel_core_driver::BuildProduct, NativeStop> {
        self.assemble_with_options().map(|(built, _)| built)
    }

    fn assemble_with_options(
        self,
    ) -> Result<(hirsel_core_driver::BuildProduct, NativeOptions), NativeStop> {
        let publication = match self.publication {
            Published::Ready(publication) => publication,
            Published::Stored(root, store) => {
                hirsel_core_driver::native::recipe_build::Publication::open(
                    self.options.compiler,
                    &store,
                    root,
                    &hirsel_core_driver::code_admission::limits::local_admission_limits(),
                )
                .map_err(|error| NativeStop::Link(error.to_string()))?
            }
        };
        let built =
            publication.assemble_image(&self.options, self.counters, self.library.as_deref())?;
        for line in self.grant_lines {
            eprintln!("{line}");
        }
        Ok((built, self.options))
    }
}

enum StagedBuild {
    Release(ReleaseLaunch),
    Objects(hirsel_core_driver::native::StagedObjectBuild),
}

impl StagedBuild {
    fn assemble_with_options(
        self,
    ) -> Result<(hirsel_core_driver::BuildProduct, NativeOptions), NativeStop> {
        match self {
            Self::Release(release) => release.assemble_with_options(),
            Self::Objects(objects) => objects.build_with_options(),
        }
    }
}

struct StagedLaunch {
    test: DefPath,
    build: StagedBuild,
    slots: InheritedSlots,
    plan: Option<identity::InstancePlan>,
    execution: Option<cache::Execution>,
    isa: Option<u8>,
    key: Option<hirsel_core_ids::ContentHash>,
    sites: Option<laws::Sites>,
    foreign: bool,
    seed: Option<u64>,
    schedule: bool,
    collection: Option<candidate::Collection>,
    timeout: Option<Duration>,
    host_nondeterministic: bool,
}

impl StagedLaunch {
    fn object_build(&self) -> Option<&hirsel_core_driver::native::StagedObjectBuild> {
        match &self.build {
            StagedBuild::Objects(objects) => Some(objects),
            StagedBuild::Release(_) => None,
        }
    }

    fn assemble(self, runner: &Runner) -> Result<TestLaunch, NativeStop> {
        let (built, options) = self.build.assemble_with_options()?;
        finish_test_launch(
            &self.test,
            &options,
            runner,
            built,
            self.slots,
            self.plan,
            self.execution,
            self.isa,
            self.key,
            self.sites,
            self.foreign,
            self.seed,
            self.schedule,
            self.collection,
            self.timeout,
            self.host_nondeterministic,
        )
    }
}

enum PreparedTestLaunch {
    Cached(TestOutcome),
    Staged(Box<StagedLaunch>),
    Ready(TestLaunch),
}

#[allow(clippy::too_many_arguments)]
fn finish_test_launch(
    test: &DefPath,
    options: &NativeOptions,
    runner: &Runner,
    built: hirsel_core_driver::BuildProduct,
    slots: InheritedSlots,
    plan: Option<identity::InstancePlan>,
    execution: Option<cache::Execution>,
    isa: Option<u8>,
    key: Option<hirsel_core_ids::ContentHash>,
    sites: Option<laws::Sites>,
    foreign: bool,
    seed: Option<u64>,
    schedule: bool,
    collection: Option<candidate::Collection>,
    timeout: Option<Duration>,
    host_nondeterministic: bool,
) -> Result<TestLaunch, NativeStop> {
    let executable = std::fs::canonicalize(&built.executable)?;
    let mut command = runner.test_command(&executable)?;
    let sim_meta = sim_minimize::configure_sim_command(&mut command, options, &built.identity)?;
    if options.manifest_test_grants {
        command.env(hirsel_core_ids::launch::TEST_MANIFEST_GRANTS_ENV, "1");
    }
    if key.is_some()
        && matches!(runner, Runner::Native)
        && let Some(level) = isa
    {
        command.env("HIRSEL_ISA_CAP", level.to_string());
    }
    for grant in options.exec_grants() {
        grant.approve(&mut command);
    }
    if let Some(seed) = seed {
        command.env(SEED_ENV, seed.to_string());
        if schedule && key.is_some() {
            command.env(hirsel_core_ids::launch::TEST_SCHEDULE_ENV, seed.to_string());
        }
    }
    let observe = Observe {
        laws: sites,
        coverage: options
            .coverage
            .is_some()
            .then(|| built.coverage().cloned()),
        foreign,
    };
    if options.test_sweep.is_some() {
        command.env(
            hirsel_core_ids::launch::TEST_SCHEDULE_ENV,
            seed.unwrap_or(0).to_string(),
        );
    }
    let mut spec =
        LaunchSpec::new(&command, slots, observe, timeout).with_image(executable.clone());
    spec.collection = collection;
    spec.test_sweep = options.test_sweep;
    let sim_ctx = sim_meta.map(
        |(build_digest_short, enable_minimize, explicit_replay_token)| {
            Box::new(sim_minimize::SimLaunchContext {
                spec: spec.clone_for_sim(),
                build_digest_short,
                root_seed: seed.unwrap_or(0),
                enable_minimize,
                explicit_replay_token,
                host_nondeterministic,
            })
        },
    );
    let execution = execution.map(|mut execution| {
        execution.collect_candidate(test, seed);
        execution.basis = options
            .remote
            .as_ref()
            .map(|r| r.basis())
            .unwrap_or_default();
        execution
    });
    Ok(TestLaunch::Run(spec, executable, plan, execution, sim_ctx))
}

enum TestLaunch {
    Cached(TestOutcome),
    Run(
        LaunchSpec,
        PathBuf,
        Option<identity::InstancePlan>,
        Option<cache::Execution>,
        Option<Box<sim_minimize::SimLaunchContext>>,
    ),
}

struct CheckedLaunch<'a> {
    isa: Option<u8>,
    decl: &'a EntryDecl,
    options: NativeOptions,
    reached: hirsel_core_driver::Reachable<'a>,
    native: Option<hirsel_core_driver::native::NativeInputs>,
    foreign_laws: bool,
    host_nondeterministic: bool,
}

impl CheckedLaunch<'_> {
    fn recipe(&self) -> bool {
        self.options.llvm_release()
            || !self.options.foreign_grants.is_empty() && !self.options.recording
    }
}

struct TestProduct<'a>(&'a CheckProduct);

impl<'product> TestProduct<'product> {
    #[cfg(test)]
    fn run_test(&self, test: &DefPath, options: &NativeOptions) -> Result<TestOutcome, NativeStop> {
        self.run_test_with_timeout(test, options, None)
    }

    #[cfg(test)]
    fn run_test_with_timeout(
        &self,
        test: &DefPath,
        options: &NativeOptions,
        timeout: Option<Duration>,
    ) -> Result<TestOutcome, NativeStop> {
        self.run_test_with_runner(test, options, timeout, &Runner::Native)
    }

    #[cfg(test)]
    fn run_test_with_runner(
        &self,
        test: &DefPath,
        options: &NativeOptions,
        timeout: Option<Duration>,
        runner: &Runner,
    ) -> Result<TestOutcome, NativeStop> {
        self.run_test_reusing(test, options, timeout, runner, None, false)
            .map(|(outcome, _)| outcome)
    }

    #[cfg(test)]
    fn run_test_reusing(
        &self,
        test: &DefPath,
        options: &NativeOptions,
        timeout: Option<Duration>,
        runner: &Runner,
        cache: Option<&TestCache>,
        rerun: bool,
    ) -> Result<(TestOutcome, Source), NativeStop> {
        let context = session::Context {
            runner,
            timeout,
            cache,
            rerun,
            ..Default::default()
        };
        session::Unit::new(
            test.clone(),
            None,
            Vec::new(),
            Vec::new(),
            None,
            Engine::Native(options.backend),
            Ok(options.clone()),
        )
        .run_here(self.0, &context)
    }

    #[allow(clippy::too_many_arguments)]
    fn test_launch(
        &self,
        test: &DefPath,
        options: &NativeOptions,
        runner: &Runner,
        cache: Option<&TestCache>,
        rerun: bool,
        seed: Option<u64>,
        recorded: Option<Option<&Path>>,
        laws: bool,
        timeout: Option<Duration>,
        schedule: bool,
        rebindings: Option<&DirRebindings>,
    ) -> Result<TestLaunch, NativeStop> {
        match self.prepare_test_launch(
            test, options, runner, cache, rerun, seed, recorded, laws, timeout, schedule, false,
            None, rebindings,
        )? {
            PreparedTestLaunch::Cached(outcome) => Ok(TestLaunch::Cached(outcome)),
            PreparedTestLaunch::Ready(launch) => Ok(launch),
            PreparedTestLaunch::Staged(staged) => staged.assemble(runner),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn prepare_test_launch(
        &self,
        test: &DefPath,
        options: &NativeOptions,
        runner: &Runner,
        cache: Option<&TestCache>,
        rerun: bool,
        seed: Option<u64>,
        recorded: Option<Option<&Path>>,
        laws: bool,
        timeout: Option<Duration>,
        schedule: bool,
        stage_native: bool,
        batch: Option<&mut StagedBatch>,
        rebindings: Option<&DirRebindings>,
    ) -> Result<PreparedTestLaunch, NativeStop> {
        let mut proxy_opts = self.granted(test, options);
        proxy_opts.store_teardown = self.0.store_teardown_def().is_some();
        proxy_opts.keep_image = cache.is_some_and(|cache| cache.attempt);
        let (proxy_key, proxy_hit) = identity::proxy_lookup(
            self.0,
            test,
            &proxy_opts,
            runner,
            cache,
            rerun,
            seed,
            laws,
            recorded.is_some(),
        )?;
        if let Some(pass) = proxy_hit {
            return Ok(PreparedTestLaunch::Cached(cached_outcome(test, pass)));
        }
        let mut checked = self.checked_test_launch(test, options, recorded, false)?;
        checked.options.keep_image = cache.is_some_and(|cache| cache.attempt);
        let plan = if cache.is_some() || schedule && seed.is_some() {
            Some(checked.plan(self.0, test, runner, laws, recorded.is_some(), None)?)
        } else {
            None
        };
        let key = plan.as_ref().and_then(|plan| plan.key(seed));
        let portable = checked.portable(recorded.is_some(), laws);
        if let (Some(cache), Some(pkey), Some(inputs)) =
            (cache, proxy_key, plan.as_ref().and_then(|plan| plan.inputs))
            && !checked.foreign_laws
        {
            cache.record_proxy(pkey, inputs, portable);
        }
        let cache = cache.map(|cache| cache.configured(checked.options.remote.clone(), portable));
        let claim = plan.as_ref().and_then(|plan| plan.claim(&checked.options));
        let coverage = checked.options.coverage.is_some();
        let served = (cache.as_ref().zip(key.zip(claim)))
            .map(|(cache, (key, claim))| cache.serve(key, claim, rerun, laws, coverage));
        let execution = match served {
            Some(Ok(pass)) => return Ok(PreparedTestLaunch::Cached(cached_outcome(test, pass))),
            Some(Err(execution)) => execution,
            None => None,
        };
        let recipe = checked.recipe();
        let CheckedLaunch {
            mut options,
            reached,
            native,
            isa,
            foreign_laws: foreign,
            host_nondeterministic,
            ..
        } = checked;
        let slots = InheritedSlots::for_launch(&mut options, rebindings);
        let options = &options;
        let sites = (laws && !foreign)
            .then(|| laws::Sites::for_reached(self.0, &reached))
            .transpose()?;
        let collection = cache.as_ref().and_then(|cache| cache.collection.clone());
        if options.coverage.is_none()
            && (recipe
                || stage_native
                || matches!(options.backend, hirsel_core_driver::native::Backend::Llvm))
        {
            let build = self.stage_native(test, reached, native, options, recipe, batch)?;
            return Ok(PreparedTestLaunch::Staged(Box::new(StagedLaunch {
                test: test.clone(),
                build,
                slots,
                plan,
                execution,
                isa,
                key,
                sites,
                foreign,
                seed,
                schedule,
                collection,
                timeout,
                host_nondeterministic,
            })));
        }
        let built = if recipe {
            self.publish_reached(test, reached, options, None)?
                .assemble()?
        } else {
            self.0
                .build_objects(test, &mut link_only::objects(reached, native), options)?
        };
        if let Some(map) = built.coverage() {
            coverage::write_map(self.0, test, options, map);
        }
        finish_test_launch(
            test,
            options,
            runner,
            built,
            slots,
            plan,
            execution,
            isa,
            key,
            sites,
            foreign,
            seed,
            schedule,
            collection,
            timeout,
            host_nondeterministic,
        )
        .map(PreparedTestLaunch::Ready)
    }

    fn checked_test_launch(
        &self,
        test: &DefPath,
        options: &NativeOptions,
        recorded: Option<Option<&Path>>,
        planning: bool,
    ) -> Result<CheckedLaunch<'product>, NativeStop> {
        let _timing = hirsel_meter::law_report::span("compile_check");
        let decl = self
            .0
            .test_entry(test)
            .ok_or_else(|| NativeStop::Entry(format!("{test} is not a discovered @test")))?
            .as_ref()
            .map_err(|error| NativeStop::Entry(error.clone()))?;
        let mut options = self.granted(test, options);
        let boundary = sim_boundary::apply_sim_world_grants(decl, &mut options)?;
        if let Some(remote) = &options.remote {
            options.remote = Some(std::sync::Arc::new(remote.test_build()));
        }
        if let Some(sweep) = options.test_sweep
            && !options.foreign_grants.is_empty()
        {
            return Err(NativeStop::Entry(format!(
                "--fail-each {} requires a test without native foreign grants",
                sweep.name()
            )));
        }
        options.store_teardown = self.0.store_teardown_def().is_some();
        let reach = |options: &NativeOptions| {
            if options.llvm_release() || !options.foreign_grants.is_empty() && !options.recording {
                Ok::<_, std::io::Error>((self.0.reachable_recipe(test, options)?, None))
            } else {
                let objects =
                    self.0
                        .reachable_rebuilding(test, options, &Default::default(), planning)?;
                Ok((objects.reached, Some(objects.native)))
            }
        };
        let (mut reached, mut native) = reach(&options)?;
        sim_boundary::check_sim_foreign(self.0, decl, &reached, &options)?;
        let foreign_laws =
            recorded.is_some() && reached.unit_opacity(self.0, test)?.root_reaches_native();
        if foreign_laws {
            options.recording = false;
            if let Some(runtime) = recorded.flatten() {
                options.runtime = runtime.to_owned();
            }
            if !options.llvm_release() {
                (reached, native) = reach(&options)?;
            }
        }
        reached.require()?;
        Ok(CheckedLaunch {
            isa: hirsel_core_layout::isa::standalone_level(),
            decl,
            options,
            reached,
            native,
            foreign_laws,
            host_nondeterministic: boundary.host_nondeterministic,
        })
    }

    fn publish_reached(
        &self,
        test: &DefPath,
        reached: hirsel_core_driver::Reachable<'_>,
        options: &NativeOptions,
        batch: Option<&mut Option<CodeStore>>,
    ) -> Result<ReleaseLaunch, NativeStop> {
        let foreign_recipe = !options.foreign_grants.is_empty() && !options.recording;
        let options = if foreign_recipe {
            options.clone()
        } else {
            options.with_bound_exec()?.into_owned()
        };
        let batch = batch.filter(|_| options.llvm_release());
        let queued = batch.is_some();
        let store = match batch {
            Some(slot) => match slot {
                Some(store) => store.clone(),
                None => slot.insert(CodeStore::test_batch(&options.cas)?).clone(),
            },
            None => CodeStore::cache(&options.cas)?,
        };
        let publication = self.0.publish_release(
            test,
            &reached,
            &options,
            &store,
            hirsel_core_ids::launch::DEFAULT_N_PLACE,
        )?;
        let grant_lines = if foreign_recipe {
            hirsel_core_driver::native::recipe_build::foreign_grant_lines(
                publication.recipe(),
                publication.root(),
            )
            .collect()
        } else {
            vec![]
        };
        let counters = reached.counters;
        drop(reached);
        Ok(ReleaseLaunch {
            publication: if queued {
                Published::Stored(publication.root(), store)
            } else {
                Published::Ready(publication)
            },
            options,
            counters,
            library: self.0.image.as_ref().map(|image| image.store_root()),
            grant_lines,
        })
    }

    fn stage_link_only_llvm(
        &self,
        test: &DefPath,
        options: &NativeOptions,
        batch: Option<&mut StagedBatch>,
    ) -> Result<StagedBuild, NativeStop> {
        let mut checked = self.checked_test_launch(test, options, None, false)?;
        let recipe = checked.recipe();
        drop(InheritedSlots::take(&mut checked.options));
        self.stage_native(
            test,
            checked.reached,
            checked.native,
            &checked.options,
            recipe,
            batch,
        )
    }

    fn stage_link_only_objects(
        &self,
        test: &DefPath,
        options: &NativeOptions,
        staged: &hirsel_core_driver::native::StagedObjects,
    ) -> Result<StagedBuild, NativeStop> {
        let mut checked = self.checked_test_launch(test, options, None, false)?;
        let recipe = checked.recipe();
        drop(InheritedSlots::take(&mut checked.options));
        if recipe {
            return self
                .publish_reached(test, checked.reached, &checked.options, None)
                .map(StagedBuild::Release);
        }
        let reached = link_only::objects(checked.reached, checked.native);
        if matches!(
            checked.options.backend,
            hirsel_core_driver::native::Backend::Llvm
        ) {
            self.0
                .stage_objects(test, reached, &checked.options, staged)
                .map(StagedBuild::Objects)
        } else {
            self.0
                .stage_cranelift_objects(test, reached, &checked.options, staged)
                .map(StagedBuild::Objects)
        }
    }

    fn stage_native(
        &self,
        test: &DefPath,
        reached: hirsel_core_driver::Reachable<'_>,
        native: Option<hirsel_core_driver::native::NativeInputs>,
        options: &NativeOptions,
        recipe: bool,
        batch: Option<&mut StagedBatch>,
    ) -> Result<StagedBuild, NativeStop> {
        match batch {
            Some(batch) if recipe => self
                .publish_reached(test, reached, options, Some(&mut batch.recipes))
                .map(StagedBuild::Release),
            None if recipe => self
                .publish_reached(test, reached, options, None)
                .map(StagedBuild::Release),
            batch => {
                let staged = batch.map(|batch| batch.objects.clone()).unwrap_or_default();
                let reached = link_only::objects(reached, native);
                if matches!(options.backend, hirsel_core_driver::native::Backend::Llvm) {
                    self.0
                        .stage_objects(test, reached, options, &staged)
                        .map(StagedBuild::Objects)
                } else {
                    self.0
                        .stage_cranelift_objects(test, reached, options, &staged)
                        .map(StagedBuild::Objects)
                }
            }
        }
    }

    fn granted(&self, test: &DefPath, options: &NativeOptions) -> NativeOptions {
        let mut options = options.clone();
        options.law_timing = true;
        options.keep_image = false;
        if let Some(Ok(decl)) = self.0.test_entry(test) {
            grant_parameters(decl, &mut options);
        }
        options
    }

    fn test_needs_exclusive_run(&self, test: &DefPath, options: &NativeOptions) -> bool {
        let options = self.granted(test, options);
        selection::needs_exclusive_run(&self.0, test, &options)
    }
}

fn cached_outcome(test: &DefPath, (output, laws, coverage, wall_time): cache::Pass) -> TestOutcome {
    TestOutcome {
        definition: test.clone(),
        output,
        timed_out: false,
        wall_time,
        corpus: None,
        laws,
        coverage,
        recorded: None,
        tape: None,
        sweep_failure: None,
        outcome_record: None,
        sim: None,
        host_nondeterministic: false,
    }
}

#[cfg(test)]
#[path = "tests/mod.rs"]
mod tests;
