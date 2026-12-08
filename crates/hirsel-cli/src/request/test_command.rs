use super::{CheckRequest, Meter, NativeOptions, Outcome, PathBuf, Remote, test_revision};
use hirsel_cli_args::{CompilerOption as Opt, Request as Invocation};
use hirsel_core_driver::installation::{Flavour, Installed};
use hirsel_core_driver::{Backend, CheckProduct};
use hirsel_core_ids::{DefPath, PackageId, launch::TestSweep};
use hirsel_pkg::package_dir::{Grants, TestRuns};
use hirsel_pkg::package_workspace::RefusalCase;
use hirsel_test_runner::test_run::{
    DEFAULT_DEBUG_REPORT_BYTES, DebugReport, DirRequests, Engine, Repro, TestCache,
};
use hirsel_test_runner::{test_run, test_run::Runner};
use std::num::NonZeroUsize;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

/// The `--filter` values that select no test of the package. Their union
/// selecting nothing skips a workspace member; the workspace refuses only a
/// filter that no member matches.
#[derive(Debug)]
pub(crate) struct Unmatched {
    pub filters: Vec<String>,
    owner: Option<PackageId>,
}

impl std::fmt::Display for Unmatched {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        for (k, filter) in self.filters.iter().enumerate() {
            if k > 0 {
                f.write_str("; ")?;
            }
            write!(f, "--filter {filter:?} matches no test")?;
            if let Some(owner) = &self.owner {
                write!(f, " of {}@{}", owner.name, owner.version)?;
            }
        }
        Ok(())
    }
}

impl std::error::Error for Unmatched {}

pub(super) type WorkspaceReport = Arc<OnceLock<DebugReport>>;

thread_local! {
    /// The workspace caller retains one report until its aggregate is emitted.
    static MEMBER_REPORT: std::cell::RefCell<Option<(WorkspaceReport, String)>> =
        const { std::cell::RefCell::new(None) };
    /// While a workspace member runs, the filters it matched no test with.
    /// Such a member runs the tests its other filters select; the workspace
    /// refuses a filter only when it matched no test in any member.
    static MEMBER_MISSES: std::cell::RefCell<Option<Vec<String>>> =
        const { std::cell::RefCell::new(None) };
}

/// Run `run` as a workspace member: a filter that matches no test of the
/// member is returned instead of refused.
pub(super) fn member_test<T>(
    report: &WorkspaceReport,
    member: &str,
    run: impl FnOnce() -> T,
) -> (T, Vec<String>) {
    let previous = MEMBER_REPORT.replace(Some((report.clone(), member.to_owned())));
    let outer = MEMBER_MISSES.replace(Some(Vec::new()));
    let ran = run();
    let misses = MEMBER_MISSES.replace(outer).unwrap_or_default();
    MEMBER_REPORT.replace(previous);
    (ran, misses)
}

/// The pass store of `hirsel test`: `--test-cache DIR`, which the request
/// resolves to the compiler store when absent, and `--no-cache-write`.
#[derive(Debug, Default)]
pub(super) struct PassStore {
    pub(super) dir: Option<PathBuf>,
    pub(super) no_write: bool,
}

pub(super) struct Request<'a> {
    pub product: Arc<CheckProduct>,
    pub refusals: Vec<serde_json::Value>,
    pub runs: TestRuns,
    pub owner: Option<PackageId>,
    pub filter: Vec<String>,
    pub exact: Vec<DefPath>,
    pub dir_rebind: DirRequests,
    pub options: NativeOptions,
    pub link_only: bool,
    pub test_explain: bool,
    pub test_since: Option<String>,
    pub comparison: Option<test_revision::Inputs>,
    pub corpus_path: Option<PathBuf>,
    pub test_cache: PassStore,
    pub test_sim: bool,
    pub test_replay: bool,
    pub test_laws: bool,
    pub test_rerun: bool,
    pub schedule: Schedule,
    pub test_coverage: bool,
    pub coverage: test_run::Flags,
    pub test_jobs: Option<NonZeroUsize>,
    pub test_timeout: Option<Duration>,
    pub test_seeds: Option<u64>,
    pub test_seed: Option<u64>,
    pub seed_base: u64,
    pub installed: Option<Installed>,
    pub charge_observation: bool,
    pub target: String,
    pub runner: Runner,
    pub expect_verdict: Option<String>,
    pub json: bool,
    pub meter: Meter,
    pub metrics: Option<PathBuf>,
    pub temporary_output: Option<hirsel_store::Scratch>,
    pub capture: Option<test_revision::Capture<'a>>,
    pub remote: Option<&'a super::remote_test::TargetRequest>,
}

impl Request<'_> {
    pub(super) fn prepare(self) -> Result<Outcome, Box<dyn std::error::Error>> {
        let _timing = hirsel_meter::law_report::span("test_planning");
        let Self {
            product,
            refusals,
            runs,
            owner,
            filter,
            exact,
            dir_rebind,
            mut options,
            link_only,
            test_explain,
            test_since,
            comparison,
            corpus_path,
            test_cache:
                PassStore {
                    dir: test_cache,
                    no_write,
                },
            test_sim,
            test_replay,
            test_laws,
            test_rerun,
            schedule:
                Schedule {
                    failed: test_failed,
                    fail_fast,
                    test_sweep,
                    list: test_list,
                    outputs,
                    debug: test_debug,
                    debug_report_bytes,
                    tape: test_tape,
                    repro,
                    mut engines,
                },
            test_coverage,
            coverage,
            test_jobs,
            test_timeout,
            test_seeds,
            test_seed,
            seed_base,
            installed,
            charge_observation,
            target,
            runner,
            expect_verdict,
            json,
            meter,
            metrics,
            temporary_output,
            capture,
            remote,
        } = self;
        let test_cache = test_cache.expect("the request resolves the pass store");
        // Exported tests must run without the store's slab host. The
        // property corpus reads the raising site's native source section.
        options.standalone |= corpus_path.is_some() || temporary_output.is_none() && !test_explain;
        let compiler = options.compiler;
        // Failures are recorded per package directory.
        let scope =
            std::fs::canonicalize(&repro.dir).or_else(|_| std::path::absolute(&repro.dir))?;
        let remote_failed = remote.and_then(|remote| remote.failed.as_deref());
        let narrowed =
            test_failed || remote_failed.is_some() || !filter.is_empty() || !exact.is_empty();
        let rounds = test_seeds.unwrap_or(1);
        let tests = test_run::select_tests(&product, &runs, owner.as_ref(), &filter, &exact)?;
        let rebound = if dir_rebind.is_empty() {
            None
        } else {
            let [test] = tests.as_slice() else {
                return Err("--rebind-dir requires --exact to select one test definition".into());
            };
            Some(dir_rebind.resolve_test(&product, test, &runs)?)
        };
        {
            // Repeated filters select their union. Each must match a test, or a
            // mistyped one would pass beside the others unnoticed.
            let mut misses: Vec<String> = Vec::new();
            for wanted in &filter {
                if !misses.contains(wanted)
                    && !tests
                        .iter()
                        .any(|test| test.to_string().contains(wanted.as_str()))
                {
                    misses.push(wanted.clone());
                }
            }
            if !misses.is_empty() {
                let member = MEMBER_MISSES.with_borrow_mut(|record| {
                    record.as_mut().map(|record| record.clone_from(&misses))
                });
                if tests.is_empty() || member.is_none() {
                    return Err(Box::new(Unmatched {
                        filters: misses,
                        owner: owner.clone(),
                    }));
                }
            }
        }
        let recorded = capture
            .as_ref()
            .map(|capture| capture.instances)
            .or(remote_failed);
        let instances = if let Some(recorded) = recorded {
            test_run::recorded_instances(&tests, recorded)
        } else if test_failed && remote.is_none() {
            let history = TestCache::read_only(&test_cache)
                .map(|cache| cache.failures(&scope))
                .unwrap_or_default();
            test_run::recorded_instances(&tests, &history)
        } else {
            if remote.is_some() {
                super::remote_test::admit_plan(tests.len(), rounds)?;
            }
            test_run::instances(&tests, test_sim, rounds, test_seed, seed_base)
        };
        if remote_failed.is_some() {
            super::remote_test::admit_plan(instances.len(), 1)?;
        }
        if remote.is_some() && narrowed && instances.is_empty() {
            return Err("the target selected no test instances".into());
        }
        if test_list {
            let listing = crate::test_output::Listing(instances);
            // The workspace prints its member listings together in manifest order.
            if hirsel_guard::output::capturing() && !hirsel_core_driver::working_sets::serving() {
                return Ok(Outcome::TestList(listing));
            }
            listing.print(json)?;
            return Ok(Outcome::Exit(0));
        }
        let test_sim = test_sim || instances.iter().any(|(_, seed)| seed.is_some());
        if test_sim && engines.contains(&Engine::Eval) {
            return Err("test: --backend eval runs no simulation seeds".into());
        }
        if engines.is_empty() {
            engines.push(Engine::Native(options.backend));
        }
        if link_only {
            let mut seen = std::collections::BTreeSet::new();
            let tests: Vec<_> = instances
                .into_iter()
                .filter_map(|(test, _)| seen.insert(test.clone()).then_some(test))
                .collect();
            return Ok(Outcome::Exit(crate::link_only::link_only(
                product, &options, &runs, &tests, json,
            )));
        }
        let corpus = corpus_path
            .as_deref()
            .filter(|_| !test_explain)
            .map(hirsel_test_runner::property_corpus::Corpus::open)
            .transpose()?;
        let cache = if rebound.is_some() {
            None
        } else if test_explain {
            TestCache::read_only(&test_cache)
        } else if test_sweep.is_none()
            && corpus.is_none()
            && !test_replay
            && matches!(runner, hirsel_test_runner::test_run::Runner::Native)
        {
            let opened = if no_write {
                TestCache::open_without_writes(&test_cache)
            } else {
                TestCache::open(&test_cache)
            };
            opened.map(|cache| {
                if let Some(remote) = remote {
                    cache.for_attempt(remote.collection.clone())
                } else {
                    cache
                }
            })
        } else {
            None
        }
        .map(|cache| cache.for_request(&options, test_debug))
        .map(|cache| match no_write {
            true => cache.without_writes(),
            false => cache,
        });
        let (debug, member) = if test_debug {
            let report = || match remote {
                Some(_) => DebugReport::with_file_limit(
                    test_cache.clone(),
                    super::remote_test::ARTIFACT_TOTAL as u64,
                    super::remote_test::ARTIFACT_BYTES as u64,
                ),
                None => DebugReport::new(
                    test_cache.clone(),
                    debug_report_bytes.unwrap_or(DEFAULT_DEBUG_REPORT_BYTES),
                ),
            };
            MEMBER_REPORT.with_borrow(|member| match member {
                Some((shared, member)) => (
                    Some(shared.get_or_init(report).clone()),
                    Some(member.clone()),
                ),
                None => (Some(report()), None),
            })
        } else {
            (None, None)
        };
        if !json && let Some(dirs) = &rebound {
            dirs.rebindings.show();
        }
        let failures = (remote.is_none()
            && !no_write
            && !test_explain
            && test_sweep.is_none()
            && rebound.is_none())
        .then(|| TestCache::open(&test_cache))
        .flatten()
        .map(|cache| (cache, scope));
        let session = hirsel_test_runner::test_run::TestSession::prepare(
            hirsel_test_runner::test_run::Prepare {
                reporter: &crate::test_output::Output,
                options,
                engines,
                runs,
                rebound,
                instances,
                repro,
                fail_fast,
                outputs,
                failures,
                refusals,
                owner,
                narrowed,
                explain: test_explain,
                cache,
                corpus,
                corpus_requested: corpus_path.is_some(),
                replay: test_replay,
                replay_tape: test_tape,
                laws: test_laws,
                debug,
                member,
                rerun: test_rerun,
                coverage: test_coverage.then_some(coverage),
                jobs: if test_sweep.is_some()
                    && (test_jobs.is_none() || std::env::var_os("HIRSEL_JOBS").is_some())
                {
                    let limit =
                        NonZeroUsize::new(hirsel_guard::jobs()).expect("positive worker limit");
                    test_jobs.map_or(limit, |jobs| jobs.min(limit))
                } else {
                    test_jobs.map_or_else(test_run::affinity_jobs, Ok)?
                },
                timeout: test_timeout,
                plain_runtime: installed.as_ref().and_then(|installed| {
                    let flavour = if charge_observation {
                        Flavour::OBSERVED
                    } else {
                        Flavour::PLAIN
                    };
                    installed.runtime(&target, flavour)
                }),
                runner,
                expect_verdict,
                json,
                meter,
                metrics,
                output: temporary_output,
                product,
            },
        );
        if let Some(capture) = capture {
            *capture.result = Some(session.into_snapshot());
            return Ok(Outcome::Exit(0));
        }
        if test_explain {
            let base = test_since
                .as_deref()
                .map(|base| {
                    test_revision::baseline(
                        compiler,
                        base,
                        &test_cache,
                        comparison.expect("a comparison has inputs"),
                        session.snapshot(),
                    )
                })
                .transpose()?;
            return Ok(Outcome::Exit(session.explain(base.as_ref(), test_failed)?));
        }
        Ok(Outcome::Test(Box::new(session)))
    }
}

/// Which instances a test request runs, how it stops, where its runs' output
/// goes, and how it reproduces a failure.
#[derive(Default)]
pub(super) struct Schedule {
    pub test_sweep: Option<TestSweep>,
    /// `--failed`: the instances that failed last in this package directory.
    pub failed: bool,
    pub fail_fast: bool,
    /// `--list`: print the selection and run nothing.
    pub list: bool,
    /// `--test-outputs`: the directory each reported run's streams are written under.
    pub outputs: Option<PathBuf>,
    /// `--debug`: keep each failing determined run's tape.
    pub debug: bool,
    pub debug_report_bytes: Option<u64>,
    /// `--replay --tape TAPE`: replay this tape instead of recording one.
    pub tape: Option<PathBuf>,
    pub repro: Repro,
    /// `--backend ENGINE[,ENGINE...]`; empty runs each test on the native
    /// backend alone.
    pub engines: Vec<Engine>,
}

impl Schedule {
    /// Whether LLVM is one of the engines, so libLLVM must load.
    pub(super) fn runs_llvm(&self) -> bool {
        self.engines.contains(&Engine::Native(Backend::Llvm))
    }

    /// Whether the request needs no native link/runtime archive.
    pub(super) fn no_rt(
        &self,
        test_command: bool,
        emit_recipe: bool,
        output_kind: hirsel_core_driver::OutputKind,
    ) -> bool {
        emit_recipe
            || output_kind == hirsel_core_driver::OutputKind::Module
            || (test_command
                && (self.list
                    || (!self.engines.is_empty()
                        && self.engines.iter().all(|e| *e == Engine::Eval))))
    }

    pub(super) fn with_repro(self, repro: Repro) -> Self {
        Self { repro, ..self }
    }
}

/// What a failure's reproduction command keeps of `invocation`: every option
/// the caller typed except selection, rounds, scheduling and several engines, which
/// the command line of each failed run replaces, and the report options (`--json`,
/// `--laws`, `--test-outputs`), which change what is reported but not what runs.
pub(super) fn repro(invocation: &Invocation<Opt>) -> Repro {
    let settings = invocation
        .typed
        .iter()
        .filter(|(option, _)| {
            !matches!(
                option,
                Opt::Filter(_)
                    | Opt::TestExact(_)
                    | Opt::Entry(_)
                    | Opt::TestFailed
                    | Opt::ListTests
                    | Opt::Sim
                    | Opt::SimSeed(_)
                    | Opt::SimSeeds(_)
                    | Opt::SeedBase(_)
                    | Opt::TestJobs(_)
                    | Opt::FailFast
                    | Opt::Json
                    | Opt::Laws
                    | Opt::DebugReportBytes(_)
                    | Opt::TestOutputs(_)
            ) && !matches!(option, Opt::TestBackend(engines) if engines.contains(','))
        })
        .flat_map(|(_, words)| words.iter().cloned())
        .collect();
    Repro {
        dir: invocation
            .positional
            .clone()
            .unwrap_or_else(|| ".".to_owned()),
        settings,
    }
}

pub(super) struct Cases {
    base: CheckRequest,
    product_root: Option<PathBuf>,
    cases: Vec<RefusalCase>,
    remote: Option<Arc<Remote>>,
}

impl Cases {
    pub(super) fn capture(
        base: &CheckRequest,
        product_root: &Option<PathBuf>,
        cases: Vec<RefusalCase>,
        remote: &Option<Arc<Remote>>,
    ) -> Option<Self> {
        (!cases.is_empty()).then(|| Self {
            base: base.clone(),
            product_root: product_root.clone(),
            cases,
            remote: remote.clone(),
        })
    }
}

/// PROG-4: check each refusal case as a dependent of the package under test and decide it
/// with the corpus's matcher, before any test runs.
pub(super) fn refusal_rows(
    driver: &mut hirsel_core_driver::Driver,
    cases: Option<Cases>,
    libraries: hirsel_core_driver::product::ProductLibraries,
    owner: &Option<PackageId>,
    json: bool,
) -> Result<Vec<serde_json::Value>, Box<dyn std::error::Error>> {
    use hirsel_test_runner::refusal_cases;
    let Some(Cases {
        mut base,
        product_root,
        cases,
        remote,
    }) = cases
    else {
        return Ok(Vec::new());
    };
    let owner = owner.as_ref().expect("a package declares refusal cases");
    let _timing = hirsel_meter::law_report::span("refusal_cases");
    let dependencies = refusal_cases::dependencies(&mut base, owner);
    if let Some(root) = &product_root {
        base = hirsel_core_driver::Driver::prepare_package_product(
            driver.compiler,
            base,
            root,
            &mut Meter::new(false),
            (false, libraries),
        )?;
    }
    let mut rows = Vec::with_capacity(cases.len());
    let record = (!driver.verify_body_ir).then(|| {
        hirsel_core_driver::request_record::RefusalCaseRecord::new(base.store.clone(), remote)
    });
    for case in &cases {
        let request = refusal_cases::request(&base, &dependencies, case);
        let row = refusal_cases::check(driver, request, record.as_ref(), case)?;
        if !json {
            if row["passed"] == true {
                println!("pass checked refusal {}", case.path);
            } else {
                println!("fail checked refusal {}", case.path);
                for failure in row["failures"].as_array().into_iter().flatten() {
                    println!("  {}", failure.as_str().unwrap_or_default());
                }
            }
        }
        rows.push(row);
    }
    Ok(rows)
}

/// PROG-4: each test's run configuration, from the package's manifest when it declares
/// one, else from the command line.
pub(super) fn runs(
    test: bool,
    entry: &mut Option<hirsel_core_ids::DefPath>,
    manifest: Option<TestRuns>,
    grants: &Grants,
    root_limit: Option<u64>,
    fixtures: std::collections::BTreeMap<String, String>,
    remote: Option<&super::remote_test::TargetRequest>,
) -> Result<Option<TestRuns>, Box<dyn std::error::Error>> {
    use crate::launch_settings as settings;
    if !test {
        return Ok(None);
    }
    *entry = None;
    let mut runs = match manifest {
        Some(mut runs) => {
            let mut configured = grants.clone();
            configured.foreign.clear();
            configured.exec.clear();
            if root_limit.is_some() || !configured.is_empty() {
                return Err("this package declares tests in hirsel.hcfg. Set tests.root_limit, dirs and grants there".into());
            }
            runs.try_grants(|run| {
                run.foreign.extend(grants.foreign.iter().cloned());
                if run.exec.is_empty() {
                    run.exec.clone_from(&grants.exec);
                }
                Ok::<_, Box<dyn std::error::Error>>(())
            })?;
            runs
        }
        None => {
            if root_limit.is_none() {
                settings::root_limit(root_limit, settings::RootLimit::AdHocTest)?;
            }
            TestRuns::given(
                root_limit.unwrap_or(settings::TEST_DEFAULT_ROOT),
                grants.clone(),
            )
        }
    };
    runs.fixtures = fixtures;
    if let Some(remote) = remote {
        runs.try_grants(|grants| remote.bind_grants(grants))?;
    }
    Ok(Some(runs))
}

pub(super) fn rounds(
    test_sim: bool,
    test_seed: Option<u64>,
    test_seeds: Option<u64>,
    seed_base: Option<u64>,
) -> Result<(bool, u64), Box<dyn std::error::Error>> {
    let test_sim = test_sim || test_seed.is_some();
    if !test_sim && test_seeds.is_some() {
        return Err("--seeds requires --sim".into());
    }
    if test_seed.is_some() && test_seeds.is_some() {
        return Err("choose one of --seed and --seeds".into());
    }
    if seed_base.is_some() && test_seeds.is_none() {
        return Err("--seed-base requires --seeds".into());
    }
    let seed_base = seed_base.unwrap_or(0);
    if seed_base.checked_add(test_seeds.unwrap_or(1) - 1).is_none() {
        return Err("--seed-base and --seeds run past the last u64 seed".into());
    }
    Ok((test_sim, seed_base))
}

pub(super) fn configure_grants(
    driver: &mut hirsel_core_driver::Driver,
    runs: Option<&TestRuns>,
    test_sim: bool,
    corpus_path: &Option<PathBuf>,
) {
    if let Some(runs) = runs {
        driver.set_test_runtime_grants(runs.fixtures.clone(), test_sim || corpus_path.is_some());
    }
}
