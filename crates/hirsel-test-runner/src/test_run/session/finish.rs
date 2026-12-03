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
            session.finish(&units.product, scope, &mut rows, &flags)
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
