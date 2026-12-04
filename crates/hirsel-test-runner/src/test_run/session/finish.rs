//! Drive a session and fold its ordered outcomes for the caller.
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
}

/// Stage every selected LLVM unit (both development and release) up front so
/// `TestSession` can drop `CheckProduct` before assembling any launch
/// (`release-memory.md`, slice 3). Returns true when every unit was staged or
/// cached.
pub(super) fn stage_llvm_handoff(units: &mut [Unit], prepare: &Prepare) -> bool {
    let can_handoff = !prepare.explain
        && !prepare.replay
        && prepare.replay_tape.is_none()
        && prepare.corpus.is_none()
        && prepare.coverage.is_none()
        && !units.is_empty()
        && (!prepare.fail_fast || units.len() == 1)
        && units.iter().all(|unit| {
            unit.engine != Engine::Eval
                && match &unit.phase {
                    Phase::Start(Err(_)) => true,
                    Phase::Start(Ok(options)) => {
                        matches!(options.backend, hirsel_core_driver::Backend::Llvm)
                    }
                    _ => false,
                }
        });
    if !can_handoff {
        return false;
    }
    let recorded = (prepare.laws || prepare.debug).then_some(prepare.plain_runtime.as_deref());
    let mut all_staged = true;
    let batch = units.len() > 1;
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
        ) {
            Ok(crate::test_run::PreparedTestLaunch::Cached(outcome)) => {
                unit.phase = Phase::Cached(outcome);
            }
            Ok(crate::test_run::PreparedTestLaunch::Staged(staged)) => {
                let staged = if batch { staged.defer() } else { Ok(staged) };
                unit.phase = match staged {
                    Ok(staged) => Phase::Staged(staged),
                    Err(stop) => Phase::Start(Err(stop)),
                };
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
    all_staged
}

impl TestSession {
    /// Drive every unit here, then finish.
    pub fn conclude(self) -> Result<i32, Box<dyn std::error::Error>> {
        self.drive(LaunchSpec::run)?;
        if let Some(error) = self.units.take_damaged_body() {
            return Err(error.into());
        }
        self.finish()
    }

    fn drive(&self, execute: impl Fn(LaunchSpec) -> io::Result<Ran> + Sync) -> io::Result<()> {
        let _execution = hirsel_core_driver::meter::law_report::span("scheduler");
        launch::drive(&self.plan, &self.units, execute)
    }

    /// The target runner uses the same scheduler and report fold as a local request.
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
    }

    /// Fold coverage, print the report, and give the request's exit status.
    pub fn finish(self) -> Result<i32, Box<dyn std::error::Error>> {
        self.finish_with(|reporter, json, finished| {
            reporter.finish(
                json,
                finished.code == 0,
                &finished.summary,
                &finished.rows,
                finished.coverage.as_ref(),
                finished.reach.as_ref(),
            )
        })
    }

    fn finish_with(
        self,
        report: impl FnOnce(&dyn Reporter, bool, Finished) -> Result<(), Box<dyn std::error::Error>>,
    ) -> Result<i32, Box<dyn std::error::Error>> {
        let Self {
            units,
            mut meter,
            metrics,
            ..
        } = self;
        let timing = hirsel_core_driver::meter::law_report::span("reporting");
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
        let failed = summary.failed != 0 || summary.timed_out != 0;
        drop(timing);
        // Native builds and failed selections write after planning. Publish
        // their packs before the caller can report completion and exit.
        let _ = hirsel_core_driver::store::commit_all();
        let code = if units.no_tests { 2 } else { i32::from(failed) };
        report(
            units.reporter,
            units.json,
            Finished {
                code,
                summary,
                rows,
                coverage,
                reach,
            },
        )?;
        meter.finish("test execution/output");
        if let Some(error) = outputs_error {
            return Err(format!("could not write --test-outputs: {error}").into());
        }
        if let Some(path) = &metrics {
            meter.write_metrics(path.clone())?;
        }
        Ok(code)
    }
}
