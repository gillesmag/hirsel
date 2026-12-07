//! PROG-4: a checked test uses the ordinary entry ABI, in a fresh process. A run
//! stop can end that process without ending another test's run.
use crate::property_corpus;
use hirsel_core_driver::code_store::CodeStore;
use hirsel_core_driver::native::{EntryDecl, EntryProvider};
use hirsel_core_driver::{CheckProduct, NativeOptions, NativeStop};
use hirsel_core_ids::DefPath;
use hirsel_core_ids::launch::{SIM_DIR_SLOT, TestSweep};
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
mod replay;
mod selection;
pub mod session;
mod slots;
mod snapshot;
mod streams;
mod tapes;
mod tripwires;
pub use cache::{Recorded, TestCache};
use coverage::CoverageCapture;
pub use coverage::{Flags, RunCoverage, Session, header, records};
pub use failure::{Repro, write_failure_groups};
use launch::Observe;
pub use launch::{LaunchSpec, Plan, Ran, Steps, UNIT_STACK, drive};
pub(crate) use laws::LawReport;
pub use session::TestSession;
pub use session::{Prepare, instances, select_tests};
use slots::InheritedSlots;
pub use snapshot::Snapshot;
use std::io;
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::Duration;
pub use tapes::{KEPT as KEPT_TAPES, Tape};

/// Execution inputs are separate from the target-independent checking products
/// and target-specific object/link products. Cross execution is always explicit.
#[derive(Clone, Debug, Default)]
pub enum Runner {
    #[default]
    Native,
    Qemu {
        emulator: std::path::PathBuf,
        sysroot: std::path::PathBuf,
    },
}

/// An engine `hirsel test --backend` runs a test on (`docs/spec/cli.md`, "Test
/// engines"): the evaluator in the compiler's own process, or a native build.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Engine {
    Eval,
    Native(hirsel_core_driver::Backend),
}

impl Engine {
    pub fn name(self) -> &'static str {
        match self {
            Self::Eval => "eval",
            Self::Native(hirsel_core_driver::Backend::Cranelift) => "cranelift",
            Self::Native(hirsel_core_driver::Backend::Llvm) => "llvm",
        }
    }

    /// `ENGINE[,ENGINE...]`: each engine once, in the order given.
    pub fn list(text: &str) -> Result<Vec<Self>, String> {
        let mut engines = Vec::new();
        for word in text.split(',') {
            let engine = match word {
                "eval" => Self::Eval,
                "cranelift" => Self::Native(hirsel_core_driver::Backend::Cranelift),
                "llvm" => Self::Native(hirsel_core_driver::Backend::Llvm),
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
    /// Validate the externally selected execution tools before compiling a run.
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
            hirsel_core_ids::launch::TEST_MANIFEST_GRANTS_ENV,
            hirsel_core_ids::launch::TEST_ADMISSION_REPORT_ENV,
            hirsel_core_ids::launch::TEST_ADMISSION_ORDINAL_ENV,
            hirsel_core_ids::launch::TEST_IO_REPORT_ENV,
            hirsel_core_ids::launch::TEST_IO_ORDINAL_ENV,
            hirsel_core_net::secret_rights::SECRET_RIGHTS_ENV,
            property_corpus::ENV,
        ] {
            command.env_remove(name);
        }
        Ok(command)
    }
}

#[derive(Debug)]
pub struct TestOutcome {
    pub definition: DefPath,
    pub output: Output,
    pub timed_out: bool,
    /// Time spent launching, running and collecting the child or replay pair.
    /// A cached result has no child time.
    pub wall_time: Duration,
    pub(crate) corpus: Option<&'static str>,
    pub(crate) laws: LawReport,
    pub(crate) coverage: RunCoverage,
    /// The recorded pass under this run's key that the run contradicted: the
    /// run is `nondeterministic` (cli.md, "Test failures").
    pub recorded: Option<Recorded>,
    /// With `--debug`, what this run kept of its tape.
    pub(crate) tape: Option<Tape>,
    pub(crate) sweep_failure: Option<launch::sweep::Failure>,
}

impl TestOutcome {
    /// PROG-3 maps every Error, failure, stop and not-started outcome to
    /// nonzero. A run that contradicts its recorded pass does not pass, nor
    /// does one whose requested law rows could not be observed.
    pub fn passed(&self) -> bool {
        !self.timed_out
            && self.output.status.success()
            && self.recorded.is_none()
            && self.sweep_failure.is_none()
            && self.unobserved_laws().is_none()
    }

    /// Why the law rows this run asked for could not be observed.
    pub fn unobserved_laws(&self) -> Option<&str> {
        match &self.laws {
            LawReport::Unobserved(cause) => Some(cause),
            _ => None,
        }
    }

    /// How a `nondeterministic` run differs from its recorded pass.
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

/// PROG-4: of its run's grants a test is granted only those its parameters
/// take, so a test without parameters is granted nothing and a grant one
/// test needs never reaches another test's launch. A `Places` parameter is
/// granted a class of the run's own `places` harness (launch.md "Launcher
/// services"); no configuration grants one.
pub(crate) fn grant_parameters(decl: &EntryDecl, options: &mut NativeOptions) {
    let kind = hirsel_pkg::grant::kind_of_type;
    let named = |name: &str| hirsel_pkg::grant::kind(name).unwrap();
    let mut taken = 0u64;
    let mut directories = 0;
    let mut exec = 0;
    let mut loaders = 0;
    for parameter in &decl.parameters {
        if let Some(kind) = kind(&parameter.ty) {
            taken |= 1 << kind;
            directories += usize::from(kind == named("Dir"));
            exec += usize::from(kind == named("Exec"));
            loaders += usize::from(kind == named("Loader"));
        }
    }
    options.grant_mask &= taken;
    options.grant_mask |= taken & ((1 << named("Places")) | (1 << named("Seed")));
    options.directories.truncate(directories);
    options.limit_entry_grants(exec, loaders);
    if taken & (1 << named("Net")) == 0 {
        options.net_rules.clear();
        options.unix_roots.clear();
    }
    if taken & (1 << named("Env")) == 0 {
        options.env_patterns = None;
    }
    let mut bound = 0; // a Sim provider binds, and is granted, only for a kind the test takes
    let mut bind = |kind: &str| {
        let bit = taken & (1 << named(kind));
        bound |= bit;
        bit != 0
    };
    let sim = &mut options.sim_providers;
    sim.clock = sim.clock.filter(|_| bind("Clock"));
    sim.random = sim.random.filter(|_| bind("Random"));
    sim.telemetry = sim.telemetry.filter(|_| bind("Telemetry"));
    options.grant_mask |= bound;
    let takes_named = |ty, name: &str| {
        decl.parameters
            .iter()
            .any(|p| kind(&p.ty) == Some(named(ty)) && p.name == name)
    };
    options
        .secret_grants
        .retain(|grant| takes_named("Secret", &grant.parameter));
    options
        .cred_grants
        .retain(|grant| takes_named("Cred", &grant.parameter));
    options.foreign_grants.retain(|interface| {
        decl.parameters
            .iter()
            .any(|param| param.foreign_interface() == Some(interface))
    });
    // One binding slot per parameter: Sim for a configured SimClock, SimRandom or
    // SimTelemetry kind and for a Dir granted a SimDir slot, else host-bound.
    let sim = options.sim_providers;
    let mut directories = options.directories.iter();
    let mut provider =
        |parameter: &hirsel_core_ir::normal::EntryParameter| match kind(&parameter.ty)? {
            k if k == named("Clock") => sim.clock.map(EntryProvider::sim_clock),
            k if k == named("Random") => sim.random.map(|_| EntryProvider::sim_random()),
            k if k == named("Telemetry") => sim.telemetry.map(|_| EntryProvider::sim_telemetry()),
            k if k == named("Dir") => {
                (directories.next()?.as_str() == SIM_DIR_SLOT).then(EntryProvider::sim_dir)
            }
            _ => None,
        };
    options.entry_providers = decl
        .parameters
        .iter()
        .map(|parameter| provider(parameter).unwrap_or(EntryProvider::Host))
        .collect();
}

pub fn affinity_jobs() -> io::Result<NonZeroUsize> {
    hirsel_host_tools::available_cpus()
}

/// A published release recipe and what its assembly takes, apart from the
/// checked product.
enum Published {
    Ready(hirsel_core_driver::native::recipe_build::Publication),
    Stored(hirsel_core_ids::ContentHash, CodeStore),
}

/// What the launches one request stages share: its release recipes publish
/// to one test batch store, and its development object builds share one set
/// of bodies.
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
    /// A test recipe is published at the default allowance because a recipe
    /// always names one. The test image links the run's own allowance, like
    /// the test's other engines, so an omitted one stays omitted and the
    /// program's `PlaceConfig.n_place` serves (launch.md "linked allowance").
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

/// Either a published release recipe or a staged LLVM development object build
/// ready to assemble after the checked product has been dropped.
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

/// An LLVM test launch (development or release) staged before the checked
/// product is dropped (`docs/implementation/release-memory.md`, slice 3).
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
}

impl StagedLaunch {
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
) -> Result<TestLaunch, NativeStop> {
    let executable = std::fs::canonicalize(&built.executable)?;
    let mut command = runner.test_command(&executable)?;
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
    let execution = execution.map(|mut execution| {
        execution.collect_candidate(test, seed);
        execution.basis = options
            .remote
            .as_ref()
            .map(|r| r.basis())
            .unwrap_or_default();
        execution
    });
    Ok(TestLaunch::Run(spec, executable, plan, execution))
}

enum TestLaunch {
    Cached(TestOutcome),
    /// The launch, the executable it runs, and the plan its pass key came
    /// from when it has one.
    Run(
        LaunchSpec,
        PathBuf,
        Option<identity::InstancePlan>,
        Option<cache::Execution>,
    ),
}

struct CheckedLaunch<'a> {
    isa: Option<u8>,
    decl: &'a EntryDecl,
    options: NativeOptions,
    reached: hirsel_core_driver::Reachable<'a>,
    foreign_laws: bool,
}

impl CheckedLaunch<'_> {
    fn recipe(&self) -> bool {
        self.options.llvm_release()
            || !self.options.foreign_grants.is_empty() && !self.options.recording
    }
}

struct TestProduct<'a>(&'a CheckProduct);

impl<'product> TestProduct<'product> {
    /// The caller supplies this test's root limit and grants explicitly. Nothing
    /// here chooses a default, shares a run, or stops the caller's remaining tests.
    #[cfg(test)]
    fn run_test(&self, test: &DefPath, options: &NativeOptions) -> Result<TestOutcome, NativeStop> {
        self.run_test_with_timeout(test, options, None)
    }

    /// An optional execution-only deadline. Checking, compiling and linking are
    /// outside this bound; a timed-out test fails without ending later runs.
    #[cfg(test)]
    fn run_test_with_timeout(
        &self,
        test: &DefPath,
        options: &NativeOptions,
        timeout: Option<Duration>,
    ) -> Result<TestOutcome, NativeStop> {
        self.run_test_with_runner(test, options, timeout, &Runner::Native)
    }

    /// Run a checked test with explicit native or emulator execution inputs.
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

    /// Reuse a passing native test when its checked code and launch inputs match.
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

    /// A test's launch, or its stored pass. `recorded` holds the plain
    /// runtime a foreign test of a recording request builds with (FFI-8);
    /// `laws` asks for law rows. One reach serves the test's plan, its pass
    /// key and its build. A seeded determined launch takes the closed
    /// schedule of its seed when `schedule` allows it.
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
    ) -> Result<TestLaunch, NativeStop> {
        match self.prepare_test_launch(
            test, options, runner, cache, rerun, seed, recorded, laws, timeout, schedule, false,
            None,
        )? {
            PreparedTestLaunch::Cached(outcome) => Ok(TestLaunch::Cached(outcome)),
            PreparedTestLaunch::Ready(launch) => Ok(launch),
            PreparedTestLaunch::Staged(staged) => staged.assemble(runner),
        }
    }

    /// Prepare a test launch up to recipe publication or object staging so
    /// native sessions can drop the checked product before linking and running.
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
    ) -> Result<PreparedTestLaunch, NativeStop> {
        let mut checked = self.checked_test_launch(test, options, recorded, false)?;
        // An attempt reserves its entire executable volume before the compiler
        // starts. Seeds share its bounded native link slots until retirement.
        checked.options.keep_image = cache.is_some_and(|cache| cache.attempt);
        let plan = if cache.is_some() || schedule && seed.is_some() {
            Some(checked.plan(self.0, test, runner, laws, recorded.is_some(), None)?)
        } else {
            None
        };
        let key = plan.as_ref().and_then(|plan| plan.key(seed));
        let portable = checked.portable(recorded.is_some(), laws);
        let cache = cache.map(|cache| cache.configured(checked.options.remote.clone(), portable));
        let claim = plan.as_ref().and_then(|plan| plan.claim(&checked.options));
        let execution = cache
            .as_ref()
            .zip(key.zip(claim))
            .and_then(|(cache, (key, claim))| cache.begin(key, claim).ok());

        let recipe = checked.recipe();
        let CheckedLaunch {
            mut options,
            mut reached,
            isa,
            foreign_laws: foreign,
            ..
        } = checked;
        let slots = InheritedSlots::take(&mut options);
        let options = &options;
        if !rerun
            && execution.is_some()
            && let Some((cache, key)) = cache.as_ref().zip(key)
            && let Some((output, laws, coverage, wall_time)) =
                cache.get(key, laws, options.coverage.is_some())
        {
            return Ok(PreparedTestLaunch::Cached(TestOutcome {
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
            }));
        }
        let sites = (laws && !foreign)
            .then(|| laws::Sites::for_reached(self.0, &reached))
            .transpose()?;
        let collection = cache.as_ref().and_then(|cache| cache.collection.clone());
        if options.coverage.is_none()
            && (recipe
                || stage_native
                || matches!(options.backend, hirsel_core_driver::Backend::Llvm))
        {
            let build = self.stage_native(test, reached, options, recipe, batch)?;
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
            })));
        }
        let built = if recipe {
            self.publish_reached(test, reached, options, None)?
                .assemble()?
        } else {
            self.0.build_objects(test, &mut reached, options)?
        };
        if let Some(map) = built.coverage() {
            coverage::write_map(self.0, test, options, map);
        }
        finish_test_launch(
            test, options, runner, built, slots, plan, execution, isa, key, sites, foreign, seed,
            schedule, collection, timeout,
        )
        .map(PreparedTestLaunch::Ready)
    }

    /// `recorded` holds the plain runtime a foreign test of a recording
    /// request builds with instead (FFI-8).
    fn checked_test_launch(
        &self,
        test: &DefPath,
        options: &NativeOptions,
        recorded: Option<Option<&Path>>,
        planning: bool,
    ) -> Result<CheckedLaunch<'product>, NativeStop> {
        let _timing = hirsel_core_driver::meter::law_report::span("compile_check");
        let decl = self
            .0
            .test_entry(test)
            .ok_or_else(|| NativeStop::Entry(format!("{test} is not a discovered @test")))?
            .as_ref()
            .map_err(|error| NativeStop::Entry(error.clone()))?;
        let mut options = self.granted(test, options);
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
                self.0.reachable_recipe(test, options)
            } else {
                self.0
                    .reachable_rebuilding(test, options, &Default::default(), planning)
            }
        };
        let mut reached = reach(&options)?;
        let foreign_laws =
            recorded.is_some() && reached.native_foreign_functions(self.0).next().is_some();
        if foreign_laws {
            options.recording = false;
            if let Some(runtime) = recorded.flatten() {
                options.runtime = runtime.to_owned();
            }
            if !options.llvm_release() {
                reached = reach(&options)?;
            }
        }
        reached.require()?;
        Ok(CheckedLaunch {
            isa: hirsel_core_layout::isa::standalone_level(),
            decl,
            options,
            reached,
            foreign_laws,
        })
    }

    /// Publish `test`'s release recipe from its compact reach, which this
    /// consumes. The result assembles without the checked product, so a
    /// caller that holds no other use for the product drops it first.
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

    /// The release recipe or staged LLVM development object build `--link-only`
    /// assembles for `test` under its configured `options`.
    fn stage_link_only_llvm(
        &self,
        test: &DefPath,
        options: &NativeOptions,
        batch: Option<&mut StagedBatch>,
    ) -> Result<StagedBuild, NativeStop> {
        let mut checked = self.checked_test_launch(test, options, None, false)?;
        let recipe = checked.recipe();
        drop(InheritedSlots::take(&mut checked.options));
        self.stage_native(test, checked.reached, &checked.options, recipe, batch)
    }

    /// Parallel-safe staging of one development object build (or a per-test
    /// recipe override) into `objects`.
    fn stage_link_only_objects(
        &self,
        test: &DefPath,
        options: &NativeOptions,
        objects: &hirsel_core_driver::native::StagedObjects,
    ) -> Result<StagedBuild, NativeStop> {
        let mut checked = self.checked_test_launch(test, options, None, false)?;
        let recipe = checked.recipe();
        drop(InheritedSlots::take(&mut checked.options));
        if recipe {
            self.publish_reached(test, checked.reached, &checked.options, None)
                .map(StagedBuild::Release)
        } else if matches!(checked.options.backend, hirsel_core_driver::Backend::Llvm) {
            self.0
                .stage_objects(test, checked.reached, &checked.options, objects)
                .map(StagedBuild::Objects)
        } else {
            self.0
                .stage_cranelift_objects(test, checked.reached, &checked.options, objects)
                .map(StagedBuild::Objects)
        }
    }

    /// Stage `reached` for assembly after `CheckProduct` drops (`release-memory.md`).
    fn stage_native(
        &self,
        test: &DefPath,
        reached: hirsel_core_driver::Reachable<'_>,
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
                let objects = batch.map(|batch| batch.objects.clone()).unwrap_or_default();
                if matches!(options.backend, hirsel_core_driver::Backend::Llvm) {
                    self.0
                        .stage_objects(test, reached, options, &objects)
                        .map(StagedBuild::Objects)
                } else {
                    self.0
                        .stage_cranelift_objects(test, reached, options, &objects)
                        .map(StagedBuild::Objects)
                }
            }
        }
    }

    /// `options` reduced to what `test`'s parameters take. A test's image is
    /// linked into its session's scratch directory and never kept.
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
        let Some(Ok(entry)) = self.0.test_entry(test) else {
            return false;
        };
        let options = &self.granted(test, options);
        // Every launch is a child process. Keep a test that uses its child's
        // initial thread in the process-only partition even with no grant parameter.
        if self.0.test_reaches_initial_foreign(test, options) {
            return true;
        }
        let grants = |kind| options.grant_mask & (1 << hirsel_pkg::grant::kind(kind).unwrap()) != 0;
        entry
            .parameters
            .iter()
            .any(|param| match param.ty.as_str() {
                // Unbound grants can open host handles during startup, but only a
                // bound parameter can use one. Drain even unbound runs before
                // starting a test that could change another run's startup inputs.
                // A directory inside the run's own working directory is
                // the run's alone.
                "core@1/core/Dir" => !options
                    .directories
                    .iter()
                    .all(|d| hirsel_pkg::package_dir::private_directory(d)),
                "core@1/core/Net" => grants("Net"),
                "core@1/core/Stdin" => grants("Stdin"),
                "core@1/core/Secret" => !options.secret_grants.is_empty(),
                "core@1/core/Clock"
                | "core@1/core/Random"
                | "core@1/core/Stdout"
                | "core@1/core/Stderr"
                | "core@1/core/Env"
                | "core@1/core/Process"
                | "core@1/core/Tasks" => false,
                _ => true,
            })
    }
}

#[cfg(test)]
#[path = "tests/mod.rs"]
mod tests;
