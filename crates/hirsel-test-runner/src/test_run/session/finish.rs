use super::*;
use crate::test_run::{
    launch::{self, OutputBudget},
    tripwires,
};

struct Finished {
    code: i32,
    summary: Summary,
    rows: Vec<serde_json::Value>,
    coverage: Option<crate::coverage::Report>,
    reach: Option<(String, serde_json::Value)>,
    rebindings: Option<crate::test_run::DirRebindings>,
}

pub(super) fn stage_native_handoff(
    units: &mut [Unit],
    prepare: &Prepare,
) -> (bool, Option<hirsel_core_driver::native::StagedObjects>) {
    let can_handoff = !prepare.explain
        && !prepare.replay
        && prepare.replay_tape.is_none()
        && prepare.corpus.is_none()
        && prepare.coverage.is_none()
        && !units.is_empty()
        && (!prepare.fail_fast || units.len() == 1)
        && units.iter().all(|unit| {
            unit.engine != Engine::Eval
                && matches!(unit.phase, Phase::Start(Err(_)) | Phase::Start(Ok(_)))
        });
    if !can_handoff {
        return (false, None);
    }
    let recorded =
        (prepare.laws || prepare.debug.is_some()).then_some(prepare.plain_runtime.as_deref());
    let mut all_staged = true;
    let batch = units.len() > 1;
    let mut staged = crate::test_run::StagedBatch::default();
    for unit in units {
        let options = match std::mem::replace(&mut unit.phase, Phase::Done) {
            Phase::Start(Ok(options)) => options,
            other => {
                unit.phase = other;
                continue;
            }
        };
        match crate::test_run::TestProduct(&prepare.product).prepare_test_launch(
            &unit.test,
            &options,
            &prepare.runner,
            prepare.cache.as_ref(),
            prepare.rerun,
            unit.seed,
            recorded,
            prepare.laws,
            prepare.timeout,
            true,
            true,
            batch.then_some(&mut staged),
            prepare.rebound.as_ref().map(|dirs| &dirs.rebindings),
        ) {
            Ok(crate::test_run::PreparedTestLaunch::Cached(outcome)) => {
                unit.phase = Phase::Cached(outcome);
            }
            Ok(crate::test_run::PreparedTestLaunch::Staged(staged)) => {
                unit.phase = Phase::Staged(staged);
            }
            Ok(crate::test_run::PreparedTestLaunch::Ready(_)) => {
                all_staged = false;
                unit.phase = Phase::Start(Ok(options));
            }
            Err(stop) => {
                unit.phase = Phase::Start(Err(stop));
            }
        }
    }
    staged.objects.finish_staging();
    (all_staged, batch.then_some(staged.objects))
}

pub(super) fn pre_emit_staged_objects(
    units: &mut [Unit],
    shared: hirsel_core_driver::native::StagedObjects,
) {
    let builds: Vec<_> = units
        .iter()
        .filter_map(|unit| match &unit.phase {
            Phase::Staged(staged) => staged.object_build(),
            _ => None,
        })
        .collect();
    if builds.is_empty() {
        return;
    }
    if let Err(error) = shared.pre_emit_and_release(&builds) {
        for unit in units {
            if matches!(unit.phase, Phase::Staged(ref staged) if staged.object_build().is_some()) {
                unit.phase = Phase::Start(Err(NativeStop::Link(error.to_string())));
            }
        }
    }
}

impl TestSession {
    pub fn conclude(self) -> Result<i32, Box<dyn std::error::Error>> {
        self.drive_local()?;
        self.finish()
    }

    pub fn conclude_json(self) -> Result<(i32, serde_json::Value), Box<dyn std::error::Error>> {
        self.drive_local()?;
        self.finish_with(|_, _, finished| {
            Ok(json_report(
                finished.code == 0,
                &finished.summary,
                &finished.rows,
                finished.coverage.as_ref(),
                finished.reach.as_ref(),
                finished.rebindings.as_ref(),
            ))
        })
    }

    fn drive_local(&self) -> io::Result<()> {
        self.drive(LaunchSpec::run)?;
        if let Some(error) = self.units.take_damaged_body() {
            return Err(error);
        }
        Ok(())
    }

    fn drive(&self, execute: impl Fn(LaunchSpec) -> io::Result<Ran> + Sync) -> io::Result<()> {
        let _execution = hirsel_meter::law_report::span("scheduler");
        launch::drive(&self.plan, &self.units, execute)
    }

    pub fn conclude_report(
        self,
        per_stream: usize,
        total_output: usize,
        report: impl FnOnce(i32, Vec<serde_json::Value>) -> Result<(), Box<dyn std::error::Error>>,
    ) -> Result<i32, Box<dyn std::error::Error>> {
        let planned = self.plan.exclusive.len() + lock(&self.units.report).rows.len();
        let budget = OutputBudget::new(per_stream, total_output);
        self.drive(|spec| spec.run_bounded(&budget))?;
        self.finish_with(|_, _, finished| {
            if finished.rows.len() != planned {
                return Err("target test session did not account for every planned row".into());
            }
            report(finished.code, finished.rows)
        })
        .map(|(code, ())| code)
    }

    pub fn finish(self) -> Result<i32, Box<dyn std::error::Error>> {
        self.finish_with(|reporter, json, finished| {
            reporter.finish(
                json,
                finished.code,
                &finished.summary,
                &finished.rows,
                finished.coverage.as_ref(),
                finished.reach.as_ref(),
                finished.rebindings.as_ref(),
            )
        })
        .map(|(code, ())| code)
    }

    fn finish_with<T>(
        self,
        report: impl FnOnce(&dyn Reporter, bool, Finished) -> Result<T, Box<dyn std::error::Error>>,
    ) -> Result<(i32, T), Box<dyn std::error::Error>> {
        let Self {
            units,
            mut meter,
            metrics,
            ..
        } = self;
        let timing = hirsel_meter::law_report::span("reporting");
        let Report {
            mut rows,
            coverage,
            reach,
            outputs_error,
            ..
        } = units
            .report
            .into_inner()
            .unwrap_or_else(PoisonError::into_inner);
        let coverage = coverage.and_then(|(session, flags)| {
            let scope = units.options.coverage.as_ref().unwrap();
            let product = units
                .product
                .as_deref()
                .expect("coverage test session holds checked product");
            session.finish(product, scope, &mut rows, &flags)
        });
        let reach = reach
            .filter(|_| !units.narrowed)
            .map(tripwires::Suite::finish);
        if let Some((store, scope)) = &units.failures
            && let Err(error) = store.record_result_rows(scope, &rows)
        {
            eprintln!("hirsel: could not record the failed tests for --failed: {error}");
        }
        let summary = Summary::from_rows(&rows);
        let failed = summary.failed != 0 || summary.timed_out != 0 || summary.incomplete != 0;
        drop(timing);
        // Native builds and failed selections write after planning. Publish
        // their packs before the caller can report completion and exit.
        let _ = hirsel_store::commit_all();
        let code = if units.no_tests { 2 } else { i32::from(failed) };
        let report = report(
            units.reporter,
            units.json,
            Finished {
                code,
                summary,
                rows,
                coverage,
                reach,
                rebindings: units.rebindings,
            },
        )?;
        meter.finish("test execution/output");
        if let Some(error) = outputs_error {
            return Err(format!("could not write --test-outputs: {error}").into());
        }
        if let Some(path) = &metrics {
            meter.write_metrics(path.clone())?;
        }
        Ok((code, report))
    }
}

impl Units {
    pub(super) fn write_outputs(
        &self,
        report: &mut Report,
        test: &DefPath,
        seed: Option<u64>,
        engine: Engine,
        output: &std::process::Output,
    ) -> Option<PathBuf> {
        let dir = self.outputs.as_deref()?;
        if report.outputs_error.is_some() {
            return None;
        }
        let engine_dir = self.engines.then(|| dir.join(engine.name()));
        match crate::test_run::streams::write(
            engine_dir.as_deref().unwrap_or(dir),
            test,
            seed,
            output,
        ) {
            Ok(stderr) => Some(stderr),
            Err(error) => {
                report.outputs_error = Some(error);
                None
            }
        }
    }
}

pub fn json_report(
    passed: bool,
    summary: &Summary,
    rows: &[serde_json::Value],
    coverage: Option<&crate::coverage::Report>,
    reach: Option<&(String, serde_json::Value)>,
    rebindings: Option<&crate::test_run::DirRebindings>,
) -> serde_json::Value {
    let mut report = serde_json::json!({"passed": passed, "tests": rows, "summary": summary});
    if let Some(rebindings) = rebindings {
        report["rebindings"] = serde_json::json!(rebindings);
    }
    if let Some(coverage) = coverage {
        report["coverage"] = coverage.document.clone();
    }
    if let Some((_, reach)) = reach {
        report["reach"] = reach.clone();
    }
    report
}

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
    fn not_run(&self, label: &str);
    fn finish(
        &self,
        json: bool,
        code: i32,
        summary: &Summary,
        rows: &[serde_json::Value],
        coverage: Option<&crate::coverage::Report>,
        reach: Option<&(String, serde_json::Value)>,
        rebindings: Option<&crate::test_run::DirRebindings>,
    ) -> Result<(), Box<dyn std::error::Error>>;
}
