use super::{Meter, NativeOptions, Outcome, PathBuf, test_revision};
use hirsel_core_driver::CheckProduct;
use hirsel_core_driver::installation::{Flavour, Installed};
use hirsel_core_ids::{DefPath, PackageId};
use hirsel_test_runner::{test_run, test_run::Runner};
use std::num::NonZeroUsize;
use std::sync::Arc;
use std::time::Duration;

pub(super) struct Request<'a> {
    pub product: Arc<CheckProduct>,
    pub runs: hirsel_pkg::package_dir::TestRuns,
    pub owner: Option<PackageId>,
    pub filter: Option<String>,
    pub exact: Vec<DefPath>,
    pub options: NativeOptions,
    pub link_only: bool,
    pub test_explain: bool,
    pub test_since: Option<String>,
    pub comparison: Option<test_revision::Inputs>,
    pub law_files: Option<hirsel_test_runner::law_lock::TestFiles>,
    pub law_directory: PathBuf,
    pub law_baseline: Option<hirsel_test_runner::law_lock::Baseline>,
    pub corpus_path: Option<PathBuf>,
    pub test_cache: PathBuf,
    pub test_sim: bool,
    pub test_replay: bool,
    pub test_laws: bool,
    pub test_write_laws: bool,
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
            runs,
            owner,
            filter,
            exact,
            options,
            link_only,
            test_explain,
            test_since,
            comparison,
            law_files,
            law_directory,
            law_baseline,
            corpus_path,
            test_cache,
            test_sim,
            test_replay,
            test_laws,
            test_write_laws,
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
        let law_inventory = law_files
            .filter(|_| !test_explain)
            .as_ref()
            .map(|files| {
                hirsel_test_runner::law_lock::Inventory::of(&product, &tests, files, &runs)
            })
            .transpose()?;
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
                owner,
                explain: test_explain,
                law_inventory,
                law_directory,
                law_baseline,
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
                write_laws: test_write_laws,
                rerun: test_rerun || test_write_laws,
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
