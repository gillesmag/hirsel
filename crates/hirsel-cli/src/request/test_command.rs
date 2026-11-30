use super::{Meter, NativeOptions, Outcome, PathBuf, test_revision};
use hirsel_core_driver::CheckProduct;
use hirsel_core_driver::installation::{Flavour, Installed};
use hirsel_core_ids::{DefPath, PackageId};
use hirsel_pkg::package_dir::{Grants, TestRuns};
use hirsel_pkg::package_workspace::RefusalCase;
use hirsel_test_runner::{test_run, test_run::Runner};
use std::num::NonZeroUsize;
use std::sync::Arc;
use std::time::Duration;

pub(super) struct Request<'a> {
    pub product: Arc<CheckProduct>,
    pub refusals: Vec<serde_json::Value>,
    pub runs: TestRuns,
    pub owner: Option<PackageId>,
    pub filter: Option<String>,
    pub exact: Vec<DefPath>,
    pub options: NativeOptions,
    pub link_only: bool,
    pub test_explain: bool,
    pub test_since: Option<String>,
    pub comparison: Option<test_revision::Inputs>,
    pub corpus_path: Option<PathBuf>,
    pub test_cache: PathBuf,
    pub test_sim: bool,
    pub test_replay: bool,
    pub test_laws: bool,
    pub test_rerun: bool,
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
    pub temporary_output: Option<hirsel_core_driver::store::Scratch>,
    pub capture: Option<&'a mut Option<test_run::Snapshot>>,
}

impl Request<'_> {
    pub(super) fn prepare(self) -> Result<Outcome, Box<dyn std::error::Error>> {
        let _timing = hirsel_core_driver::meter::law_report::span("test_planning");
        let Self {
            product,
            refusals,
            runs,
            owner,
            filter,
            exact,
            options,
            link_only,
            test_explain,
            test_since,
            comparison,
            corpus_path,
            test_cache,
            test_sim,
            test_replay,
            test_laws,
            test_rerun,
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
        } = self;
        let tests =
            test_run::select_tests(&product, &runs, owner.as_ref(), filter.as_deref(), &exact)?;
        if link_only {
            return Ok(Outcome::Exit(crate::link_only::link_only(
                product, &options, &runs, &tests, json,
            )));
        }
        let corpus = corpus_path
            .as_deref()
            .filter(|_| !test_explain)
            .map(hirsel_test_runner::property_corpus::Corpus::open)
            .transpose()?;
        let session = hirsel_test_runner::test_run::TestSession::prepare(
            hirsel_test_runner::test_run::Prepare {
                reporter: &crate::test_output::Output,
                options,
                runs,
                tests,
                refusals,
                owner,
                narrowed: filter.is_some() || !exact.is_empty(),
                explain: test_explain,
                // The server reads the pass cache; the process that runs a test writes it.
                cache: if test_explain {
                    hirsel_test_runner::test_run::TestCache::read_only(&test_cache)
                } else if corpus.is_none()
                    && !test_replay
                    && matches!(runner, hirsel_test_runner::test_run::Runner::Native)
                {
                    hirsel_test_runner::test_run::TestCache::open(&test_cache)
                } else {
                    None
                },
                corpus,
                corpus_requested: corpus_path.is_some(),
                sim: test_sim,
                replay: test_replay,
                laws: test_laws,
                rerun: test_rerun,
                coverage: test_coverage.then_some(coverage),
                jobs: test_jobs.map_or_else(hirsel_test_runner::test_run::affinity_jobs, Ok)?,
                timeout: test_timeout,
                seeds: test_seeds.unwrap_or(1),
                seed: test_seed,
                seed_base,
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
            *capture = Some(session.into_snapshot());
            return Ok(Outcome::Exit(0));
        }
        if test_explain {
            let base = test_since
                .as_deref()
                .map(|base| {
                    test_revision::baseline(
                        base,
                        &test_cache,
                        comparison.expect("a comparison has inputs"),
                    )
                })
                .transpose()?;
            return Ok(Outcome::Exit(session.explain(base.as_ref())?));
        }
        Ok(Outcome::Test(Box::new(session)))
    }
}

/// PROG-4: check each refusal case as a dependent of the package under test and decide it
/// with the corpus's matcher, before any test runs.
pub(super) fn refusal_rows(
    driver: &mut hirsel_core_driver::Driver,
    cases: Option<(
        hirsel_core_driver::CheckRequest,
        Option<PathBuf>,
        Vec<RefusalCase>,
    )>,
    libraries: impl Fn() -> hirsel_core_driver::product::ProductLibraries,
    owner: &Option<PackageId>,
    json: bool,
) -> Result<Vec<serde_json::Value>, Box<dyn std::error::Error>> {
    use hirsel_test_runner::refusal_cases;
    let Some((base, product_root, cases)) = cases else {
        return Ok(Vec::new());
    };
    let owner = owner.as_ref().expect("a package declares refusal cases");
    let _timing = hirsel_core_driver::meter::law_report::span("refusal_cases");
    let mut rows = Vec::with_capacity(cases.len());
    for case in &cases {
        let mut meter = Meter::new(false);
        let mut request = refusal_cases::request(&base, owner, case);
        if let Some(root) = &product_root {
            request = hirsel_core_driver::Driver::prepare_package_product(
                driver.compiler,
                request,
                root,
                &mut meter,
                (false, libraries()),
            )?;
        }
        let product = driver.check(request, &mut meter)?;
        let row = refusal_cases::row(&product, case)?;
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
    manifest: Option<TestRuns>,
    grants: &Grants,
    root_limit: Option<u64>,
) -> Result<TestRuns, Box<dyn std::error::Error>> {
    use crate::launch_settings as settings;
    Ok(match manifest {
        Some(runs) => {
            let mut configured = grants.clone();
            configured.foreign.clear();
            configured.exec.clear();
            if root_limit.is_some() || !configured.is_empty() {
                return Err("this package declares tests in hirsel.hcfg. Set tests.root_limit, dirs and grants there".into());
            }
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
    })
}

pub(super) fn rounds(
    test_sim: bool,
    test_seed: Option<u64>,
    test_seeds: Option<u64>,
    seed_base: Option<u64>,
    test_replay: bool,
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
    if test_sim && test_replay {
        return Err("choose one of --sim and --replay".into());
    }
    Ok((test_sim, seed_base))
}
