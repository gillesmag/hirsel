//! A `hirsel test` request as a session (`docs/spec/cli.md`, "The resident
//! compiler"): the driver checks and builds, and hands each unit's launches
//! to its caller, which runs them ([`super::launch::drive`]) and steps the unit
//! with what ran. Each unit is stepped and run on one of the request's `-j`
//! workers, from its reach through its build to its last launch. Its rows
//! print in unit order as units end; coverage folds
//! at [`TestSession::finish`]. A one-shot request drives its
//! own session; a resident compiler's client drives the server's.
use super::cache::Execution;
pub use super::failure::Summary;
mod finish;
pub use finish::{Reporter, json_report};

/// Summarize the complete ordered results returned by a target session.
pub fn summarize(rows: &[serde_json::Value]) -> Summary {
    Summary::from_rows(rows)
}
use super::failure::{self, Repro};
use super::launch::{LaunchSpec, Plan, Ran};
use super::replay::{self, Recording};
pub use super::selection::{instances, select_tests};
use super::snapshot::{Snapshot, TestPlan};
use super::tapes::{self, Pending, Tape};
use super::{Engine, RunCoverage, Runner, Source, TestCache, TestLaunch, TestOutcome};
use crate::property_corpus::{self, Corpus, SavedEntry};
use hirsel_core_driver::Meter;
use hirsel_core_driver::{CheckProduct, NativeOptions, NativeStop};
use hirsel_core_ids::{DefPath, PackageId};
use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

type TestResult = Result<(TestOutcome, Source), NativeStop>;

/// What every unit of a request shares.
pub(super) struct Context<'a> {
    pub runner: &'a Runner,
    pub timeout: Option<Duration>,
    pub replay: bool,
    pub replay_tape: Option<&'a Path>,
    pub expect_verdict: Option<&'a str>,
    pub cache: Option<&'a TestCache>,
    pub rerun: bool,
    pub laws: bool,
    pub debug: bool,
    pub plain_runtime: Option<&'a Path>,
    pub corpus: Option<&'a Corpus>,
}

static NATIVE: Runner = Runner::Native;

impl Default for Context<'_> {
    fn default() -> Self {
        Self {
            runner: &NATIVE,
            timeout: None,
            replay: false,
            replay_tape: None,
            expect_verdict: None,
            cache: None,
            rerun: false,
            laws: false,
            debug: false,
            plain_runtime: None,
            corpus: None,
        }
    }
}

impl Context<'_> {
    /// A recording request's plain runtime, for foreign tests (FFI-8).
    fn recorded(&self) -> Option<Option<&Path>> {
        (self.laws || self.debug).then_some(self.plain_runtime)
    }
}

/// One test of one round on one engine, from its configured options to its outcome.
pub(super) struct Unit {
    place_seed: Option<hirsel_pkg::package_dir::PlaceSeed>,
    open_places: Vec<String>,
    sealed_creds: Vec<super::launch::SealedCred>,
    test: DefPath,
    seed: Option<u64>,
    engine: Engine,
    sweep_jobs: usize,
    memory_budget: u64,
    phase: Phase,
}

enum Phase {
    Start(Result<NativeOptions, NativeStop>),
    Cached(TestOutcome),
    Staged(Box<super::StagedLaunch>),
    Run(Option<Result<Pending, Tape>>, Option<Execution>),
    Record(Recording),
    Replay(Recording, TestOutcome),
    Saved {
        entry: property_corpus::Entry,
        executable: PathBuf,
        options: NativeOptions,
    },
    Search {
        executable: PathBuf,
        stale: bool,
        replay_time: Duration,
    },
    Done,
}

/// A unit's next launch, or its end.
type Next = Result<LaunchSpec, (TestOutcome, Source)>;

impl Unit {
    pub(super) fn new(
        test: DefPath,
        place_seed: Option<hirsel_pkg::package_dir::PlaceSeed>,
        open_places: Vec<String>,
        sealed_creds: Vec<super::launch::SealedCred>,
        seed: Option<u64>,
        engine: Engine,
        options: Result<NativeOptions, NativeStop>,
    ) -> Self {
        let memory_budget = options.as_ref().map_or(0, |options| options.root_limit);
        Self {
            test,
            place_seed,
            open_places,
            sealed_creds,
            seed,
            engine,
            sweep_jobs: 1,
            memory_budget,
            phase: Phase::Start(options),
        }
    }

    /// The launch this unit needs after `ran` (None to start it), or its result.
    fn step(
        &mut self,
        product: Option<&CheckProduct>,
        cx: &Context<'_>,
        ran: Option<Result<Ran, String>>,
    ) -> Result<LaunchSpec, TestResult> {
        match self.advance(product, cx, ran) {
            Ok(Ok(mut spec)) => {
                spec.place_seed.clone_from(&self.place_seed);
                spec.open_places.clone_from(&self.open_places);
                spec.sealed_creds.clone_from(&self.sealed_creds);
                spec.sweep_jobs = self.sweep_jobs;
                spec.memory_budget = self.memory_budget;
                Ok(spec)
            }
            Ok(Err(done)) => Err(Ok(done)),
            Err(stop) => {
                self.phase = Phase::Done;
                Err(Err(stop))
            }
        }
    }

    /// Run every launch of this unit here.
    #[cfg(test)]
    pub(super) fn run_here(mut self, product: &CheckProduct, cx: &Context<'_>) -> TestResult {
        let mut ran = None;
        loop {
            match self.step(Some(product), cx, ran.take()) {
                Ok(spec) => ran = Some(spec.run().map_err(|error| error.to_string())),
                Err(result) => return result,
            }
        }
    }

    fn advance(
        &mut self,
        product: Option<&CheckProduct>,
        cx: &Context<'_>,
        ran: Option<Result<Ran, String>>,
    ) -> Result<Next, NativeStop> {
        let test = self.test.clone();
        let test = &test;
        let ran = ran
            .map(|ran| ran.map(|ran| ran.outcome(test)))
            .transpose()
            .map_err(|error| NativeStop::Input(io::Error::other(error)))?;
        let done = |outcome| Ok(Err((outcome, Source::Executed)));
        let seed = self.seed;
        let cached = |outcome| {
            if cx.debug {
                tapes::forget(cx.cache, test, seed);
            }
            Ok(Err((outcome, Source::Cached)))
        };
        let phase = std::mem::replace(&mut self.phase, Phase::Done);
        match (phase, ran) {
            (Phase::Cached(outcome), None) => cached(outcome),
            (Phase::Staged(staged), None) => {
                let launch = staged.assemble(cx.runner)?;
                self.start_launch(cx, launch)
            }
            (Phase::Start(options), None) => {
                let options = options?;
                let product = product.expect("unstaged test unit holds checked product");
                if self.engine == Engine::Eval {
                    return done(evaluate(product, test, &options, cx.timeout)?);
                }
                if let Some(tape) = cx.replay_tape {
                    let spec = super::TestProduct(product)
                        .replay_kept(test, &options, tape, cx.runner, cx.timeout)?;
                    self.phase = Phase::Run(None, None);
                    return Ok(Ok(spec));
                }
                if cx.replay {
                    let (spec, recording) = super::TestProduct(product)
                        .replay_record(test, &options, cx.runner, cx.laws, cx.timeout)?;
                    self.phase = Phase::Record(recording);
                    return Ok(Ok(spec));
                }
                if let Some(corpus) = cx.corpus {
                    corpus.check_grants(
                        &super::TestProduct(product)
                            .granted(test, &options)
                            .directories,
                    )?;
                    return match corpus.read(test)? {
                        SavedEntry::Missing => {
                            self.search(product, cx, options, false, Duration::ZERO)
                        }
                        SavedEntry::Stale => {
                            corpus.retire(test)?;
                            self.search(product, cx, options, true, Duration::ZERO)
                        }
                        SavedEntry::Current(entry) => {
                            let (spec, executable) = corpus_launch(
                                product,
                                cx,
                                test,
                                &options,
                                entry.launch_seed,
                                &entry.input,
                            )?;
                            self.phase = Phase::Saved {
                                entry,
                                executable,
                                options,
                            };
                            Ok(Ok(spec))
                        }
                    };
                }
                let launch = super::TestProduct(product).test_launch(
                    test,
                    &options,
                    cx.runner,
                    cx.cache,
                    cx.rerun,
                    self.seed,
                    cx.recorded(),
                    cx.laws,
                    cx.timeout,
                    true,
                )?;
                self.start_launch(cx, launch)
            }
            (Phase::Run(tape, execution), Some(mut outcome)) => {
                if let Some(execution) = execution {
                    execution.publish(&mut outcome, cx.laws)?;
                }
                // A kept tape's replay writes no law rows.
                if cx.laws && outcome.laws == super::LawReport::Off {
                    outcome.laws =
                        super::LawReport::Unobserved("the replay writes no law rows".into());
                }
                outcome.tape = tapes::end(tape, &outcome);
                done(outcome)
            }
            (Phase::Record(recording), Some(record)) => {
                let product = product.expect("replay test unit holds checked product");
                match super::TestProduct(product)
                    .replay_after_record(test, &recording, record, cx.runner, cx.timeout)?
                {
                    Ok(outcome) => done(outcome),
                    Err((spec, record)) => {
                        self.phase = Phase::Replay(recording, record);
                        Ok(Ok(spec))
                    }
                }
            }
            (Phase::Replay(_tape, record), Some(replayed)) => {
                done(replay::verdict(record, replayed, cx.expect_verdict)?)
            }
            (
                Phase::Saved {
                    entry,
                    executable,
                    options,
                },
                Some(mut outcome),
            ) => {
                let product = product.expect("corpus test unit holds checked product");
                let corpus = cx.corpus.expect("a corpus unit has its corpus");
                match property_corpus::report(&outcome.output, outcome.timed_out, &executable) {
                    Some(property_corpus::Report::Stale) => {
                        corpus.retire(test)?;
                        let replay_time = outcome.wall_time;
                        self.search(product, cx, options, true, replay_time)
                    }
                    Some(property_corpus::Report::Failure(failure)) => {
                        outcome.corpus = Some(if entry.confirms(&failure) {
                            "confirmed"
                        } else {
                            corpus.write(test, entry.launch_seed, failure)?;
                            "changed-failure"
                        });
                        done(outcome)
                    }
                    None => {
                        if outcome.passed() {
                            return Err(NativeStop::Entry(
                                "test did not verify its saved property corpus entry".into(),
                            ));
                        }
                        outcome.corpus = Some("unverified");
                        done(outcome)
                    }
                }
            }
            (
                Phase::Search {
                    executable,
                    stale,
                    replay_time,
                },
                Some(mut outcome),
            ) => {
                let corpus = cx.corpus.expect("a corpus unit has its corpus");
                outcome.wall_time += replay_time;
                if let Some(property_corpus::Report::Failure(failure)) =
                    property_corpus::report(&outcome.output, outcome.timed_out, &executable)
                {
                    corpus.write(test, self.seed, failure)?;
                    outcome.corpus = Some(if stale { "stale-and-saved" } else { "saved" });
                } else if stale {
                    outcome.corpus = Some("stale");
                }
                done(outcome)
            }
            _ => Err(NativeStop::Entry(format!(
                "{test}: the test session stepped a unit out of order"
            ))),
        }
    }

    fn start_launch(&mut self, cx: &Context<'_>, launch: TestLaunch) -> Result<Next, NativeStop> {
        match launch {
            TestLaunch::Cached(outcome) => {
                if cx.debug {
                    tapes::forget(cx.cache, &self.test, self.seed);
                }
                Ok(Err((outcome, Source::Cached)))
            }
            TestLaunch::Run(mut spec, _, plan, execution) => {
                let tape = cx
                    .debug
                    .then(|| tapes::start(cx.cache, &self.test, self.seed, plan.as_ref()));
                if let Some(Ok(pending)) = &tape {
                    pending.record(&mut spec)?;
                }
                self.phase = Phase::Run(tape, execution);
                Ok(Ok(spec))
            }
        }
    }

    fn search(
        &mut self,
        product: &CheckProduct,
        cx: &Context<'_>,
        options: NativeOptions,
        stale: bool,
        replay_time: Duration,
    ) -> Result<Next, NativeStop> {
        let (spec, executable) =
            corpus_launch(product, cx, &self.test, &options, self.seed, "search")?;
        self.phase = Phase::Search {
            executable,
            stale,
            replay_time,
        };
        Ok(Ok(spec))
    }
}

/// An evaluator run of `test`, here on the unit's worker: it has no launch.
fn evaluate(
    product: &CheckProduct,
    test: &DefPath,
    options: &NativeOptions,
    timeout: Option<Duration>,
) -> Result<TestOutcome, NativeStop> {
    use std::os::unix::process::ExitStatusExt;
    let run = product.evaluate_test(test, options, timeout)?;
    let status = if run.timed_out {
        // Match native `child.kill()` on timeout: non-success with `code() == None`.
        std::process::ExitStatus::from_raw(libc::SIGKILL)
    } else {
        std::process::ExitStatus::from_raw(run.status << 8)
    };
    Ok(TestOutcome {
        definition: test.clone(),
        output: std::process::Output {
            status,
            stdout: run.stdout,
            stderr: run.stderr,
        },
        timed_out: run.timed_out,
        wall_time: run.wall_time,
        corpus: None,
        laws: Default::default(),
        coverage: RunCoverage::Unobserved("evaluated".into()),
        recorded: None,
        tape: None,
        sweep_failure: None,
        outcome_record: run.outcome_record,
    })
}

fn corpus_launch(
    product: &CheckProduct,
    cx: &Context<'_>,
    test: &DefPath,
    options: &NativeOptions,
    seed: Option<u64>,
    input: &str,
) -> Result<(LaunchSpec, PathBuf), NativeStop> {
    let TestLaunch::Run(mut spec, executable, _, _) = super::TestProduct(product).test_launch(
        test,
        options,
        cx.runner,
        None,
        true,
        seed,
        cx.recorded(),
        cx.laws,
        cx.timeout,
        false,
    )?
    else {
        unreachable!("corpus runs have no pass cache")
    };
    spec.set_env(property_corpus::ENV, input);
    Ok((spec, executable))
}

/// What `hirsel test` decided before its session starts.
pub struct Prepare {
    pub reporter: &'static dyn Reporter,
    pub product: Arc<CheckProduct>,
    pub options: NativeOptions,
    pub runs: hirsel_pkg::package_dir::TestRuns,
    /// The selected tests, each once, in selection order.
    pub tests: Vec<DefPath>,
    /// Each run of a selected test and its seed, in report order.
    pub instances: Vec<(DefPath, Option<u64>)>,
    /// The engines each instance runs on, in order; never empty. A test passes
    /// only when it passes on every one.
    pub engines: Vec<Engine>,
    /// What a failure's reproduction command keeps of this command.
    pub repro: Repro,
    /// Start no unit after the first failure.
    pub fail_fast: bool,
    /// `--test-outputs`: each reported run's stdout and stderr are written under it.
    pub outputs: Option<PathBuf>,
    /// Where the runs that failed are recorded, and the package directory they
    /// are recorded under.
    pub failures: Option<(TestCache, PathBuf)>,
    /// The report rows of the package's refusal cases (PROG-4), decided before any test runs.
    pub refusals: Vec<serde_json::Value>,
    pub owner: Option<PackageId>,
    /// A filter or `--exact` chose the tests: the run cannot say what the
    /// suite misses, so it has no package reach section.
    pub narrowed: bool,
    pub explain: bool,
    pub corpus: Option<Corpus>,
    pub corpus_requested: bool,
    pub cache: Option<TestCache>,
    pub sim: bool,
    pub replay: bool,
    /// `--replay --tape TAPE`: the tape each selected run replays.
    pub replay_tape: Option<PathBuf>,
    pub laws: bool,
    /// `--debug`: keep the tape of each failing determined run.
    pub debug: bool,
    pub rerun: bool,
    pub coverage: Option<super::Flags>,
    pub jobs: NonZeroUsize,
    pub timeout: Option<Duration>,
    pub seeds: u64,
    pub seed: Option<u64>,
    pub seed_base: u64,
    pub runner: Runner,
    pub plain_runtime: Option<PathBuf>,
    pub expect_verdict: Option<String>,
    pub json: bool,
    pub meter: Meter,
    pub metrics: Option<PathBuf>,
    pub output: Option<hirsel_store::Scratch>,
}

/// A `hirsel test` request between its check and its exit status.
pub struct TestSession {
    units: Units,
    plan: Plan,
    snapshot: Option<Snapshot>,
    meter: Meter,
    metrics: Option<PathBuf>,
    /// Where the request's tests are built; removed with the session.
    _output: Option<hirsel_store::Scratch>,
}

/// A session's units, which its scheduler steps from as many threads as it
/// runs units at once ([`super::launch::drive`]). One thread steps a unit at
/// a time; rows still report in unit order.
pub struct Units {
    reporter: &'static dyn Reporter,
    product: Option<Arc<CheckProduct>>,
    options: NativeOptions,
    runner: Runner,
    timeout: Option<Duration>,
    replay: bool,
    replay_tape: Option<PathBuf>,
    expect_verdict: Option<String>,
    cache: Option<TestCache>,
    rerun: bool,
    laws: bool,
    debug: bool,
    plain_runtime: Option<PathBuf>,
    corpus: Option<Corpus>,
    units: Vec<Mutex<Unit>>,
    /// Each unit's test, seed and engine, in report order.
    instances: Vec<(DefPath, Option<u64>, Engine)>,
    /// More than one engine was selected: each row names its engine.
    engines: bool,
    /// Held while a unit of the test steps: the rounds of one test build into
    /// one output directory, so they build one at a time.
    building: BTreeMap<DefPath, Mutex<()>>,
    repro: Repro,
    fail_fast: bool,
    outputs: Option<PathBuf>,
    /// A unit has ended without passing.
    failed: AtomicBool,
    /// A unit hit a recoverable damaged local body record; abort the session so
    /// the CLI can re-check and heal inline instead of exiting with failure.
    damaged_body: Mutex<Option<String>>,
    failures: Option<(TestCache, PathBuf)>,
    report: Mutex<Report>,
    narrowed: bool,
    no_tests: bool,
    json: bool,
}

/// What a session reports, in unit order.
struct Report {
    /// Ended units not yet reported, until every earlier one is. None is a
    /// unit `--fail-fast` never started.
    ended: BTreeMap<usize, Option<TestResult>>,
    reported: usize,
    rows: Vec<serde_json::Value>,
    coverage: Option<(super::Session, super::Flags)>,
    reach: Option<super::tripwires::Suite>,
    /// The first `--test-outputs` write that failed; it fails the request.
    outputs_error: Option<std::io::Error>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl TestSession {
    pub fn prepare(mut prepare: Prepare) -> Self {
        let Prepare {
            product,
            options,
            runs,
            instances,
            engines,
            corpus,
            replay,
            ..
        } = &prepare;
        let several = engines.len() > 1;
        let mut units = Vec::new();
        let mut runs_of = Vec::new();
        let mut exclusive = Vec::new();
        let mut memory = Vec::new();
        let sweep_jobs = if options.test_sweep.is_some() && matches!(prepare.runner, Runner::Native)
        {
            prepare.jobs.get()
        } else {
            1
        };
        for (test, seed) in instances {
            for &engine in engines {
                let mut configured = super::selection::configure(
                    product,
                    runs,
                    options,
                    test,
                    seed.is_some(),
                    prepare.corpus_requested,
                    *replay,
                );
                if let Ok(test_options) = &mut configured {
                    if let Engine::Native(backend) = engine {
                        test_options.backend = backend;
                    }
                    if several {
                        test_options.output = test_options.output.join(engine.name());
                    }
                }
                let mut sealed_creds = Vec::new();
                if let (Ok(test_options), Some(entries)) = (&configured, runs.sealed_creds(test)) {
                    match super::launch::resolve_sealed_creds(product, test, test_options, entries)
                    {
                        Ok(resolved) => sealed_creds = resolved,
                        Err(stop) => configured = Err(stop),
                    }
                }
                let needs = configured.as_ref().is_ok_and(|test_options| {
                    super::TestProduct(product).test_needs_exclusive_run(test, test_options)
                });
                // An evaluated test runs on its worker, never in a launch.
                exclusive.push(needs && engine != Engine::Eval);
                memory.push(configured.as_ref().map_or(0, |options| options.root_limit));
                runs_of.push((test.clone(), *seed, engine));
                let mut unit = Unit::new(
                    test.clone(),
                    runs.place_seed(test).cloned(),
                    runs.open_places(test).to_vec(),
                    sealed_creds,
                    *seed,
                    engine,
                    configured,
                );
                if !needs {
                    unit.sweep_jobs = sweep_jobs;
                }
                units.push(unit);
            }
        }
        // Only an explanation plans ahead; a run plans each test as it builds it.
        let snapshot = prepare.explain.then(|| {
            let mut seen = BTreeSet::new();
            let mut leaves = Default::default();
            let tests = units
                .iter()
                .filter(|unit| seen.insert(unit.test.clone()))
                .map(|unit| {
                    let Phase::Start(options) = &unit.phase else {
                        unreachable!()
                    };
                    let row = match options {
                        Ok(options) => {
                            TestPlan::of(unit.test.clone(), product, options, &prepare, &mut leaves)
                        }
                        Err(stop) => TestPlan::refused(unit.test.clone(), stop.to_string()),
                    };
                    (unit.test.clone(), row)
                })
                .collect();
            Snapshot::new(&prepare, leaves, tests)
        });
        // A sweep owns the request's launch budget until all its ordinals retire.
        let serial = options.test_sweep.is_some()
            || units.len() <= 1
            || *replay
            || corpus.is_some()
            || (options.recording && !prepare.laws && !prepare.debug)
            || options.replay.is_some()
            || options.logical_charge_report.is_some()
            || !matches!(prepare.runner, Runner::Native);
        let jobs = if serial { 1 } else { prepare.jobs.get() };
        let no_tests = prepare.tests.is_empty() && prepare.refusals.is_empty();
        let reach = (prepare.laws && !prepare.explain)
            .then(|| prepare.owner.clone())
            .and_then(|owner| owner.or_else(|| Some(prepare.tests.first()?.0.package.clone())))
            .map(|package| super::tripwires::Suite::new(&prepare.product, package));
        // Native test sessions (Cranelift and LLVM, development and release)
        // stage their builds before assembly so the checked product is dropped
        // ahead of linking and execution (`release-memory.md`, slice 3).
        let handoff = finish::stage_native_handoff(&mut units, &prepare);
        for (unit, budget) in units.iter().zip(&mut memory) {
            if matches!(unit.phase, Phase::Cached(_)) {
                *budget = 0;
            }
        }
        let coverage = prepare
            .coverage
            .map(|flags| (super::Session::new(&prepare.options, flags.runs), flags));
        let product = if handoff {
            drop(prepare.product);
            hirsel_core_driver::working_sets::settle_for_link();
            None
        } else {
            // An explanation needs only its snapshot when checking its comparison revision.
            (!prepare.explain).then_some(prepare.product)
        };
        prepare.meter.finish("test planning");
        let building = prepare
            .tests
            .iter()
            .map(|test| (test.clone(), Mutex::new(())))
            .collect();
        Self {
            units: Units {
                product,
                cache: prepare.cache,
                options: prepare.options,
                runner: prepare.runner,
                timeout: prepare.timeout,
                replay: prepare.replay,
                replay_tape: prepare.replay_tape,
                expect_verdict: prepare.expect_verdict,
                rerun: prepare.rerun,
                laws: prepare.laws,
                debug: prepare.debug,
                plain_runtime: prepare.plain_runtime,
                corpus: prepare.corpus,
                units: units.into_iter().map(Mutex::new).collect(),
                instances: runs_of,
                engines: several,
                building,
                repro: prepare.repro,
                fail_fast: prepare.fail_fast,
                outputs: prepare.outputs,
                failed: AtomicBool::new(false),
                damaged_body: Mutex::new(None),
                failures: prepare.failures,
                report: Mutex::new(Report {
                    ended: BTreeMap::new(),
                    reported: 0,
                    rows: prepare.refusals,
                    coverage,
                    reach,
                    outputs_error: None,
                }),
                narrowed: prepare.narrowed,
                no_tests,
                reporter: prepare.reporter,
                json: prepare.json,
            },
            plan: Plan {
                jobs,
                exclusive,
                memory,
            },
            snapshot,
            meter: prepare.meter,
            metrics: prepare.metrics,
            _output: prepare.output,
        }
    }

    pub fn plan(&self) -> &Plan {
        &self.plan
    }

    #[cfg(test)]
    pub(crate) fn holds_product(&self) -> bool {
        self.units.product.is_some()
    }

    /// What steps this session's units, from any number of threads.
    pub fn units(&self) -> &Units {
        &self.units
    }

    pub fn into_snapshot(self) -> Snapshot {
        self.snapshot.expect("an explained session has a snapshot")
    }

    pub fn explain(&self, base: Option<&Snapshot>) -> io::Result<i32> {
        let u = &self.units;
        self.snapshot.as_ref().expect("explained snapshot").write(
            u.cache.as_ref(),
            u.options.compiler,
            u.rerun,
            u.json,
            base,
        )
    }
}

impl Units {
    pub(super) fn take_damaged_body(&self) -> Option<io::Error> {
        lock(&self.damaged_body)
            .take()
            .map(|message| io::Error::other(hirsel_core_driver::DamagedBody::recoverable(message)))
    }

    /// The launch `unit` needs after `ran` (None to start it); None once it
    /// ended, its row reported as soon as every earlier unit's is.
    pub fn step(&self, unit: usize, ran: Option<Result<Ran, String>>) -> Option<LaunchSpec> {
        if lock(&self.damaged_body).is_some() {
            return None;
        }
        let cx = Context {
            runner: &self.runner,
            timeout: self.timeout,
            replay: self.replay,
            replay_tape: self.replay_tape.as_deref(),
            expect_verdict: self.expect_verdict.as_deref(),
            cache: self.cache.as_ref(),
            rerun: self.rerun,
            laws: self.laws,
            debug: self.debug,
            plain_runtime: self.plain_runtime.as_deref(),
            corpus: self.corpus.as_ref(),
        };
        let _timing = hirsel_meter::law_report::span("test_preparation");
        let mut state = lock(self.units.get(unit)?);
        let result = if ran.is_none() && self.fail_fast && self.failed.load(Ordering::Acquire) {
            None
        } else {
            let finishing = matches!(state.phase, Phase::Run(..)) && ran.is_some();
            let step = || state.step(self.product.as_deref(), &cx, ran);
            let result = if finishing {
                step()
            } else {
                let _building = self.building.get(&self.instances[unit].0).map(lock);
                super::build_grant::compile(step)
            };
            match result {
                Ok(spec) => return Some(spec),
                Err(Err(stop))
                    if !hirsel_core_driver::working_sets::serving()
                        && hirsel_core_driver::is_recoverable_damaged_body(&stop) =>
                {
                    let mut damaged = lock(&self.damaged_body);
                    if damaged.is_none() {
                        *damaged = Some(stop.to_string());
                    }
                    return None;
                }
                Err(result) => {
                    if !matches!(&result, Ok((outcome, _)) if outcome.passed()) {
                        self.failed.store(true, Ordering::Release);
                    }
                    Some(result)
                }
            }
        };
        drop(state);
        let mut report = lock(&self.report);
        let report = &mut *report;
        report.ended.insert(unit, result);
        while let Some(result) = report.ended.remove(&report.reported) {
            self.report(report, report.reported, result);
            report.reported += 1;
        }
        None
    }

    fn report(&self, report: &mut Report, unit: usize, result: Option<TestResult>) {
        let (test, seed, engine) = self.instances[unit].clone();
        let (json, several) = (self.json, self.engines);
        let label = match (seed, several) {
            (None, false) => test.to_string(),
            (Some(seed), false) => format!("{test} (seed {seed})"),
            (None, true) => format!("{test} ({})", engine.name()),
            (Some(seed), true) => format!("{test} (seed {seed}, {})", engine.name()),
        };
        let Some(result) = result else {
            if !json {
                self.reporter.not_run(&label);
            }
            let mut row =
                serde_json::json!({"definition":test.to_string(),"passed":false,"not_run":true});
            if let Some(seed) = seed {
                row["seed"] = seed.into();
            }
            row["engine"] = engine.name().into();
            report.rows.push(row);
            return;
        };
        let repro = self.repro.line(&test, seed, several.then_some(engine));
        let mut row = match result {
            Ok((outcome, source)) => {
                // Each engine's runs write under DIR/ENGINE.
                let outputs = match &self.outputs {
                    Some(dir) if several => Some(dir.join(engine.name())),
                    dir => dir.clone(),
                };
                if let Some(dir) = &outputs
                    && report.outputs_error.is_none()
                    && let Err(error) = super::streams::write(dir, &test, seed, &outcome.output)
                {
                    report.outputs_error = Some(error);
                }
                let passed = outcome.passed();
                let wall_ms =
                    (source == Source::Executed).then(|| outcome.wall_time.as_secs_f64() * 1000.0);
                let original_wall_ms = (source == Source::Cached)
                    .then(|| u64::try_from(outcome.wall_time.as_millis()).unwrap_or(u64::MAX));
                let source = source.as_str();
                let corpus_note = outcome
                    .corpus
                    .map_or_else(String::new, |state| format!(" [property corpus {state}]"));
                let strength = self.laws.then(|| outcome.laws.strength());
                let mut laws_note = strength.map_or_else(String::new, |class| format!(" {class}"));
                let index = report.rows.len();
                if let Some((session, _)) = &mut report.coverage {
                    laws_note.push_str(&session.run(index, &test, seed, passed, &outcome.coverage));
                }
                if !json {
                    self.reporter.outcome(
                        &outcome,
                        passed,
                        wall_ms,
                        source,
                        &label,
                        &corpus_note,
                        &laws_note,
                        &repro,
                    );
                }
                let mut row = serde_json::json!({"definition":test.to_string(),"passed":passed,"source":source,"status":outcome.output.status.code(),"stdout":String::from_utf8_lossy(&outcome.output.stdout),"timed_out":outcome.timed_out,"wall_ms":wall_ms,"original_wall_ms":original_wall_ms});
                if !passed {
                    row["failure"] = failure::of_outcome(&outcome);
                    row["repro"] = repro.into();
                }
                if let Some(state) = outcome.corpus {
                    row["property_corpus"] = state.into();
                }
                if let Some(tape) = &outcome.tape {
                    tape.report(&self.repro, &test, seed, json, &mut row);
                }
                if let Some(strength) = strength {
                    let reach = report
                        .reach
                        .as_mut()
                        .and_then(|suite| suite.test(&label, Some(&outcome.laws)));
                    if !json {
                        outcome.laws.print();
                        if let Some(reach) = reach {
                            println!("  reach {reach} tripwires");
                        }
                    }
                    row["law_strength"] = strength.into();
                    row["laws"] = outcome.laws.json_rows();
                    row["reach"] = reach.into();
                }
                row
            }
            Err(error) => {
                let index = report.rows.len();
                if let Some((session, _)) = &mut report.coverage {
                    session.run(
                        index,
                        &test,
                        seed,
                        false,
                        &RunCoverage::Unobserved("stopped".into()),
                    );
                }
                let mut row = serde_json::json!({"definition":test.to_string(),"passed":false,"source":"executed","failure":failure::of_stop(&error),"repro":repro,"wall_ms":null});
                if let Some(suite) = &mut report.reach {
                    let foreign = matches!(error, NativeStop::ForeignRecording { .. });
                    suite.test(&label, foreign.then_some(&super::LawReport::Foreign));
                }
                if self.laws {
                    row["law_strength"] = if matches!(error, NativeStop::ForeignRecording { .. }) {
                        "unobserved (FFI-8)"
                    } else {
                        "unobserved"
                    }
                    .into();
                    row["laws"] = serde_json::json!([]);
                }
                if !json {
                    self.reporter.stopped(&label, &error, &repro);
                }
                row
            }
        };
        if let Some(seed) = seed {
            row["seed"] = seed.into();
        }
        row["engine"] = engine.name().into();
        report.rows.push(row);
    }
}
