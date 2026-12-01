//! A `hirsel test` request as a session (`docs/spec/cli.md`, "The resident
//! compiler"): the driver checks and builds, and hands each unit's launches
//! to its caller, which runs them ([`super::launch::drive`]) and steps the unit
//! with what ran. Its rows print in unit order as units end; coverage folds
//! at [`TestSession::finish`]. A one-shot request drives its
//! own session; a resident compiler's client drives the server's.
pub use super::failure::Summary;
use super::failure::{self, Repro};
use super::identity::InstancePlan;
use super::launch::{LaunchSpec, Plan, Ran, Steps};
use super::replay::{self, Recording};
use super::snapshot::{Snapshot, TestPlan};
use super::tapes::{self, Pending, Tape};
use super::{RunCoverage, Runner, SEED_ENV, Source, TestCache, TestLaunch, TestOutcome};
use crate::property_corpus::{self, Corpus, SavedEntry};
use hirsel_core_driver::Meter;
use hirsel_core_driver::{CheckProduct, NativeOptions, NativeStop};
use hirsel_core_ids::{ContentHash, DefPath, PackageId};
use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::sync::Arc;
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
    pub plan: Option<&'a TestPlan>,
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
            plan: None,
            laws: false,
            debug: false,
            plain_runtime: None,
            corpus: None,
        }
    }
}

impl Context<'_> {
    fn cached(
        &self,
        test: &DefPath,
        seed: Option<u64>,
        plan: &InstancePlan,
        covered: bool,
    ) -> Option<TestOutcome> {
        if self.rerun {
            return None;
        }
        let (output, laws, coverage) = self.cache?.get(plan.key(seed)?, self.laws, covered)?;
        Some(TestOutcome {
            definition: test.clone(),
            output,
            timed_out: false,
            wall_time: Duration::ZERO,
            corpus: None,
            laws,
            coverage,
            recorded: None,
            tape: None,
        })
    }

    /// A recording request's plain runtime, for foreign tests (FFI-8).
    fn recorded(&self) -> Option<Option<&Path>> {
        (self.laws || self.debug).then_some(self.plain_runtime)
    }
}

/// One test of one round, from its configured options to its outcome.
pub(super) struct Unit {
    test: DefPath,
    seed: Option<u64>,
    phase: Phase,
}

enum Phase {
    Start(Result<NativeOptions, NativeStop>),
    Run(Option<Result<Pending, Tape>>),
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
        seed: Option<u64>,
        options: Result<NativeOptions, NativeStop>,
    ) -> Self {
        Self {
            test,
            seed,
            phase: Phase::Start(options),
        }
    }

    /// The launch this unit needs after `ran` (None to start it), or its result.
    fn step(
        &mut self,
        product: &CheckProduct,
        cx: &Context<'_>,
        ran: Option<Result<Ran, String>>,
    ) -> Result<LaunchSpec, TestResult> {
        match self.advance(product, cx, ran) {
            Ok(Ok(spec)) => Ok(spec),
            Ok(Err(done)) => Err(Ok(done)),
            Err(stop) => {
                self.phase = Phase::Done;
                Err(Err(stop))
            }
        }
    }

    /// Run every launch of this unit here.
    pub(super) fn run_here(mut self, product: &CheckProduct, cx: &Context<'_>) -> TestResult {
        let mut ran = None;
        loop {
            match self.step(product, cx, ran.take()) {
                Ok(spec) => ran = Some(spec.run().map_err(|error| error.to_string())),
                Err(result) => return result,
            }
        }
    }

    fn advance(
        &mut self,
        product: &CheckProduct,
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
        match (std::mem::replace(&mut self.phase, Phase::Done), ran) {
            (Phase::Start(options), None) => {
                let options = options?;
                if let Some(tape) = cx.replay_tape {
                    let spec = super::TestProduct(product)
                        .replay_kept(test, &options, tape, cx.runner, cx.timeout)?;
                    self.phase = Phase::Run(None);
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
                let plan = match cx.plan {
                    Some(plan) => match &plan.checked {
                        Ok(plan) => Some(plan),
                        Err(reason) => return Err(NativeStop::Entry(reason.clone())),
                    },
                    None => None,
                };
                let seed = self.seed;
                let cached = |outcome| {
                    if cx.debug {
                        tapes::forget(cx.cache, test, seed);
                    }
                    Ok(Err((outcome, Source::Cached)))
                };
                if let Some(plan) = plan
                    && let Some(outcome) =
                        cx.cached(test, self.seed, plan, options.coverage.is_some())
                {
                    return cached(outcome);
                }
                match super::TestProduct(product).test_launch(
                    test,
                    &options,
                    cx.runner,
                    cx.cache,
                    cx.rerun || plan.is_some(),
                    self.seed,
                    cx.recorded(),
                    cx.laws,
                    cx.timeout,
                    plan,
                )? {
                    TestLaunch::Cached(outcome) => cached(outcome),
                    TestLaunch::Run(mut spec, _) => {
                        let tape = cx.debug.then(|| tapes::start(cx.cache, test, seed, plan));
                        if let Some(Ok(pending)) = &tape {
                            pending.record(&mut spec)?;
                        }
                        self.phase = Phase::Run(tape);
                        Ok(Ok(spec))
                    }
                }
            }
            (Phase::Run(tape), Some(mut outcome)) => {
                outcome.tape = tapes::end(tape, &outcome);
                done(outcome)
            }
            (Phase::Record(recording), Some(record)) => {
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

fn corpus_launch(
    product: &CheckProduct,
    cx: &Context<'_>,
    test: &DefPath,
    options: &NativeOptions,
    seed: Option<u64>,
    input: &str,
) -> Result<(LaunchSpec, PathBuf), NativeStop> {
    let TestLaunch::Run(mut spec, executable) = super::TestProduct(product).test_launch(
        test,
        options,
        cx.runner,
        None,
        true,
        seed,
        cx.recorded(),
        cx.laws,
        cx.timeout,
        None,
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
    pub output: Option<hirsel_core_driver::store::Scratch>,
}

/// A `hirsel test` request between its check and its exit status.
pub struct TestSession {
    reporter: &'static dyn Reporter,
    product: Arc<CheckProduct>,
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
    units: Vec<Unit>,
    plan: Plan,
    snapshot: Option<Snapshot>,
    repro: Repro,
    fail_fast: bool,
    outputs: Option<PathBuf>,
    /// The first `--test-outputs` write that failed; it fails the request.
    outputs_error: Option<std::io::Error>,
    /// A unit has ended without passing.
    failed: bool,
    failures: Option<(TestCache, PathBuf)>,
    /// Ended units not yet reported, until every earlier one is. None is a
    /// unit `--fail-fast` never started.
    ended: BTreeMap<usize, Option<TestResult>>,
    reported: usize,
    rows: Vec<serde_json::Value>,
    coverage: Option<(super::Session, super::Flags)>,
    reach: Option<super::tripwires::Suite>,
    narrowed: bool,
    no_tests: bool,
    json: bool,
    meter: Meter,
    metrics: Option<PathBuf>,
    /// Where the request's tests are built; removed with the session.
    _output: Option<hirsel_core_driver::store::Scratch>,
}

impl TestSession {
    pub fn prepare(mut prepare: Prepare) -> Self {
        let Prepare {
            product,
            options,
            runs,
            tests,
            instances,
            sim,
            corpus,
            replay,
            ..
        } = &prepare;
        let mut units = Vec::new();
        let mut exclusive = Vec::new();
        for (test, seed) in instances {
            let configured = configure(
                product,
                runs,
                options,
                test,
                seed.is_some(),
                prepare.corpus_requested,
                *replay,
            );
            exclusive.push(configured.as_ref().is_ok_and(|test_options| {
                super::TestProduct(product).test_needs_exclusive_run(test, test_options)
            }));
            units.push(Unit::new(test.clone(), *seed, configured));
        }
        let snapshot = if prepare.explain
            || prepare.cache.is_some()
            || *sim && corpus.is_none() && !*replay
        {
            let mut seen = BTreeSet::new();
            let configured = units.iter().filter(|unit| seen.insert(unit.test.clone()));
            let mut leaves = Default::default();
            let tests = configured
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
            Some(Snapshot::new(&prepare, tests))
        } else {
            None
        };
        if !prepare.explain
            && let Some(cache) = &prepare.cache
            && let Some(snapshot) = &snapshot
        {
            let _ = cache.save_snapshot(snapshot);
        }
        let serial = tests.len() <= 1
            || *replay
            || corpus.is_some()
            || (options.recording && !prepare.laws && !prepare.debug)
            || options.replay.is_some()
            || options.logical_charge_report.is_some()
            || !matches!(prepare.runner, Runner::Native);
        let jobs = if serial { 1 } else { prepare.jobs.get() };
        let coverage = prepare
            .coverage
            .map(|flags| (super::Session::new(&prepare.options, flags.runs), flags));
        let no_tests = prepare.tests.is_empty() && prepare.refusals.is_empty();
        let reach = (prepare.laws && !prepare.explain)
            .then(|| prepare.owner.clone())
            .and_then(|owner| owner.or_else(|| Some(prepare.tests.first()?.0.package.clone())))
            .map(|package| super::tripwires::Suite::new(&prepare.product, package));
        prepare.meter.finish("test planning");
        Self {
            product: prepare.product,
            options: prepare.options,
            runner: prepare.runner,
            timeout: prepare.timeout,
            replay: prepare.replay,
            replay_tape: prepare.replay_tape,
            expect_verdict: prepare.expect_verdict,
            cache: prepare.cache,
            rerun: prepare.rerun,
            laws: prepare.laws,
            debug: prepare.debug,
            plain_runtime: prepare.plain_runtime,
            corpus: prepare.corpus,
            units,
            plan: Plan { jobs, exclusive },
            snapshot,
            repro: prepare.repro,
            fail_fast: prepare.fail_fast,
            outputs: prepare.outputs,
            outputs_error: None,
            failed: false,
            failures: prepare.failures,
            ended: BTreeMap::new(),
            reported: 0,
            rows: prepare.refusals,
            coverage,
            reach,
            narrowed: prepare.narrowed,
            no_tests,
            reporter: prepare.reporter,
            json: prepare.json,
            meter: prepare.meter,
            metrics: prepare.metrics,
            _output: prepare.output,
        }
    }

    pub fn plan(&self) -> &Plan {
        &self.plan
    }

    pub fn into_snapshot(self) -> Snapshot {
        self.snapshot.expect("an explained session has a snapshot")
    }

    pub fn explain(&self, base: Option<&Snapshot>) -> io::Result<i32> {
        self.snapshot
            .as_ref()
            .expect("an explained session has a snapshot")
            .write(self.cache.as_ref(), self.rerun, self.json, base)
    }

    /// The launch `unit` needs after `ran` (None to start it); None once it
    /// ended, its row reported as soon as every earlier unit's is.
    pub fn step(&mut self, unit: usize, ran: Option<Result<Ran, String>>) -> Option<LaunchSpec> {
        let cx = Context {
            runner: &self.runner,
            timeout: self.timeout,
            replay: self.replay,
            replay_tape: self.replay_tape.as_deref(),
            expect_verdict: self.expect_verdict.as_deref(),
            cache: self.cache.as_ref(),
            rerun: self.rerun,
            plan: self
                .snapshot
                .as_ref()
                .and_then(|snapshot| snapshot.tests.get(&self.units.get(unit)?.test)),
            laws: self.laws,
            debug: self.debug,
            plain_runtime: self.plain_runtime.as_deref(),
            corpus: self.corpus.as_ref(),
        };
        let _timing = hirsel_core_driver::meter::law_report::span("test_preparation");
        let state = self.units.get_mut(unit)?;
        let result = if ran.is_none() && self.fail_fast && self.failed {
            None
        } else {
            match state.step(&self.product, &cx, ran) {
                Ok(spec) => return Some(spec),
                Err(result) => {
                    self.failed |= !matches!(&result, Ok((outcome, _)) if outcome.passed());
                    Some(result)
                }
            }
        };
        self.ended.insert(unit, result);
        while let Some(result) = self.ended.remove(&self.reported) {
            self.report(self.reported, result);
            self.reported += 1;
        }
        None
    }

    /// Drive every unit here, then finish.
    pub fn conclude(mut self) -> Result<i32, Box<dyn std::error::Error>> {
        let plan = std::mem::replace(
            &mut self.plan,
            Plan {
                jobs: 1,
                exclusive: Vec::new(),
            },
        );
        let execution = hirsel_core_driver::meter::law_report::span("scheduler");
        super::launch::drive(&plan, &mut self)?;
        drop(execution);
        self.finish()
    }

    /// Fold coverage, print the report, and give
    /// the request's exit status.
    pub fn finish(mut self) -> Result<i32, Box<dyn std::error::Error>> {
        let timing = hirsel_core_driver::meter::law_report::span("reporting");
        let coverage = self.coverage.take().and_then(|(session, flags)| {
            let scope = self.options.coverage.as_ref().unwrap();
            session.finish(&self.product, scope, &mut self.rows, &flags)
        });
        let reach = self
            .reach
            .take()
            .filter(|_| !self.narrowed)
            .map(super::tripwires::Suite::finish);
        if let Some((store, scope)) = &self.failures {
            let tests = || {
                self.rows
                    .iter()
                    .filter(|row| row["refusal"] != true && row["not_run"] != true)
            };
            let ran = tests()
                .map(|row| row["definition"].as_str().unwrap().to_owned())
                .collect();
            let failed = tests()
                .filter(|row| row["passed"] == false)
                .map(|row| {
                    (
                        row["definition"].as_str().unwrap().to_owned(),
                        row["seed"].as_u64(),
                    )
                })
                .collect();
            if let Err(error) = store.record_failures(scope, &ran, failed) {
                eprintln!("hirsel: could not record the failed tests for --failed: {error}");
            }
        }
        let summary = Summary::from_rows(&self.rows);
        let failed = summary.failed != 0 || summary.timed_out != 0;
        let passed = !self.no_tests && !failed;
        drop(timing);
        self.reporter.finish(
            self.json,
            passed,
            &summary,
            &self.rows,
            coverage.as_ref(),
            reach.as_ref(),
        )?;
        self.meter.finish("test execution/output");
        if let Some(error) = self.outputs_error.take() {
            return Err(format!("could not write --test-outputs: {error}").into());
        }
        if let Some(path) = &self.metrics {
            self.meter.write_metrics(path.clone())?;
        }
        Ok(if self.no_tests { 2 } else { i32::from(failed) })
    }

    fn report(&mut self, unit: usize, result: Option<TestResult>) {
        let Unit { test, seed, .. } = &self.units[unit];
        let (test, seed) = (test.clone(), *seed);
        let json = self.json;
        let label = seed.map_or_else(|| test.to_string(), |seed| format!("{test} (seed {seed})"));
        let Some(result) = result else {
            if !json {
                self.reporter.not_run(&label);
            }
            let mut row =
                serde_json::json!({"definition":test.to_string(),"passed":false,"not_run":true});
            if let Some(seed) = seed {
                row["seed"] = seed.into();
            }
            self.rows.push(row);
            return;
        };
        let repro = self.repro.line(&test, seed);
        let mut row = match result {
            Ok((outcome, source)) => {
                if let Some(dir) = &self.outputs
                    && self.outputs_error.is_none()
                    && let Err(error) = super::streams::write(dir, &test, seed, &outcome.output)
                {
                    self.outputs_error = Some(error);
                }
                let passed = outcome.passed();
                let wall_ms =
                    (source == Source::Executed).then(|| outcome.wall_time.as_secs_f64() * 1000.0);
                let source = source.as_str();
                let corpus_note = outcome
                    .corpus
                    .map_or_else(String::new, |state| format!(" [property corpus {state}]"));
                let strength = self.laws.then(|| outcome.laws.strength());
                let mut laws_note = strength.map_or_else(String::new, |class| format!(" {class}"));
                if let Some((session, _)) = &mut self.coverage {
                    laws_note.push_str(&session.run(
                        self.rows.len(),
                        &test,
                        seed,
                        passed,
                        &outcome.coverage,
                    ));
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
                let mut row = serde_json::json!({"definition":test.to_string(),"passed":passed,"source":source,"status":outcome.output.status.code(),"stdout":String::from_utf8_lossy(&outcome.output.stdout),"timed_out":outcome.timed_out,"wall_ms":wall_ms});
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
                    let reach = self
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
                if let Some((session, _)) = &mut self.coverage {
                    session.run(
                        self.rows.len(),
                        &test,
                        seed,
                        false,
                        &RunCoverage::Unobserved("stopped".into()),
                    );
                }
                let mut row = serde_json::json!({"definition":test.to_string(),"passed":false,"source":"executed","failure":failure::of_stop(&error),"repro":repro,"wall_ms":null});
                if let Some(suite) = &mut self.reach {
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
        self.rows.push(row);
    }
}

impl Steps for TestSession {
    fn step(
        &mut self,
        unit: usize,
        ran: Option<Result<Ran, String>>,
    ) -> io::Result<Option<LaunchSpec>> {
        Ok(TestSession::step(self, unit, ran))
    }
}

/// Each run of `tests`: one round per seed, each round every test in order.
pub fn instances(
    tests: &[DefPath],
    sim: bool,
    seeds: u64,
    seed: Option<u64>,
    seed_base: u64,
) -> Vec<(DefPath, Option<u64>)> {
    let rounds = if tests.is_empty() { 0 } else { seeds };
    (0..rounds)
        .flat_map(|round| {
            let seed = sim.then_some(seed.unwrap_or(seed_base + round));
            tests.iter().map(move |test| (test.clone(), seed))
        })
        .collect()
}

pub fn select_tests(
    product: &CheckProduct,
    runs: &hirsel_pkg::package_dir::TestRuns,
    owner: Option<&PackageId>,
    filter: Option<&str>,
    exact: &[DefPath],
) -> Result<Vec<DefPath>, String> {
    let own_tests = || {
        product
            .tests()
            .filter(|path| owner.is_none_or(|owner| &path.0.package == owner))
    };
    runs.check_names(&own_tests().collect())?;
    Ok(own_tests()
        .filter(|path| {
            filter.is_none_or(|filter| path.to_string().contains(filter))
                && (exact.is_empty() || exact.contains(path))
        })
        .cloned()
        .collect())
}

/// Each test's own run configuration; one test's never changes another's.
pub(super) fn configure(
    product: &CheckProduct,
    runs: &hirsel_pkg::package_dir::TestRuns,
    options: &NativeOptions,
    test: &DefPath,
    seeded: bool,
    corpus: bool,
    replay: bool,
) -> Result<NativeOptions, NativeStop> {
    let mut test_options = options.for_test(runs, test);
    let mut grant_env = |name| {
        let env = test_options
            .env_patterns
            .get_or_insert_with(Default::default);
        if !env.covers(name) {
            env.extend(hirsel_core_net::EnvPatterns::parse(name).unwrap());
        }
        test_options.grant_mask |= 1 << hirsel_pkg::grant::kind("Env").unwrap();
    };
    if seeded || corpus {
        grant_env(SEED_ENV);
    }
    if corpus {
        grant_env(property_corpus::ENV);
    }
    if let Some(Ok(decl)) = product.test_entry(test) {
        let exec = decl
            .parameters
            .iter()
            .filter(|p| p.ty == "core@1/core/Exec")
            .count();
        if !replay {
            // Every grant this test's command line does not approve,
            // Exec then Foreign, each in parameter order.
            let mut refusals = Vec::new();
            for grant in test_options.exec_grants().iter().take(exec) {
                if !options
                    .exec_grants()
                    .iter()
                    .any(|approved| approved.request.text() == grant.request.text())
                {
                    refusals.push(grant.refusal());
                }
            }
            for interface in decl.parameters.iter().filter_map(|p| p.foreign_interface()) {
                let refusal = format!(
                    "not granted: Foreign[{interface}]: pass --grant Foreign={interface} to hirsel test"
                );
                // A contained interface needs no command-line approval (FFI-14).
                let approved = options.foreign_grants.contains(interface)
                    || product.contains_foreign_module(interface);
                if (!test_options.foreign_grants.contains(interface) || !approved)
                    && !refusals.contains(&refusal)
                {
                    refusals.push(refusal);
                }
            }
            if !refusals.is_empty() {
                return Err(NativeStop::Entry(refusals.join("\n")));
            }
            for grant in test_options.exec_grants_mut().iter_mut().take(exec) {
                grant.workdir = Some(std::env::current_dir()?);
                grant.seal_policy().map_err(NativeStop::Entry)?;
            }
        }
    }
    test_options.output = options
        .output
        .join(ContentHash::of_bytes(test.to_string().as_bytes()).to_string());
    Ok(test_options)
}

/// Receives test results in their original selection order.
pub trait Reporter: Sync {
    fn outcome(
        &self,
        outcome: &TestOutcome,
        passed: bool,
        wall_ms: Option<f64>,
        source: &str,
        label: &str,
        corpus_note: &str,
        laws_note: &str,
        repro: &str,
    );
    fn stopped(&self, label: &str, error: &NativeStop, repro: &str);
    /// A unit `--fail-fast` never started.
    fn not_run(&self, label: &str);
    fn finish(
        &self,
        json: bool,
        passed: bool,
        summary: &Summary,
        rows: &[serde_json::Value],
        coverage: Option<&crate::coverage::Report>,
        reach: Option<&(String, serde_json::Value)>,
    ) -> Result<(), Box<dyn std::error::Error>>;
}
