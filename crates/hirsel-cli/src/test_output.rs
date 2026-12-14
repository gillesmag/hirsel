use hirsel_core_driver::NativeStop;
use hirsel_envelope::{
    ContractMode, Diagnostic, DiagnosticKind, Effect, Envelope, ExitClass, Outcome, Refusal,
    RefusalCode, RetryPolicy,
};
use hirsel_test_runner::{
    coverage::Report,
    test_run::{
        TestOutcome, diagnostics_from_rows,
        session::{Reporter, Summary, json_report},
        write_failure_groups,
    },
};
use std::io::{self, Write};

pub(crate) fn emit_test_envelope(mut env: Envelope<serde_json::Value>) -> io::Result<()> {
    env.normalize();
    hirsel_cli_args::exits::admit("test", env.exit);
    let value = serde_json::to_value(&env).map_err(io::Error::other)?;
    hirsel_meter::law_report::finish(&value)
}

pub struct Listing(pub(crate) Vec<(hirsel_core_ids::DefPath, Option<u64>)>);

impl Listing {
    pub(crate) fn rows(&self) -> impl Iterator<Item = serde_json::Value> + '_ {
        self.0
            .iter()
            .map(|(test, seed)| serde_json::json!({"definition": test.to_string(), "seed": seed}))
    }

    pub(crate) fn print(&self, json: bool) -> io::Result<()> {
        if json {
            let tests: Vec<_> = self.rows().collect();
            let mut env = Envelope::ok(
                "test",
                ContractMode::Read,
                Some(serde_json::json!({"mode": "list", "tests": tests})),
            );
            env.outcome = Outcome::new("Listed", Effect::None);
            emit_test_envelope(env)?;
        } else {
            for (test, seed) in &self.0 {
                match seed {
                    Some(seed) => println!("{test} (seed {seed})"),
                    None => println!("{test}"),
                }
            }
        }
        Ok(())
    }
}

pub(crate) struct Output;

impl Reporter for Output {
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
    ) {
        let Some(wall_ms) = wall_ms else {
            println!("pass {source} {label}{laws_note}");
            return;
        };
        if passed {
            let host_note = if outcome.host_nondeterministic {
                " [host-nondeterministic]"
            } else {
                ""
            };
            println!("pass {source} {label}{corpus_note}{laws_note}{host_note} ({wall_ms:.3} ms)");
            return;
        }
        if outcome.incomplete() {
            let mut reason = "incomplete (SimOutsideWait)".to_owned();
            if !outcome.output.stderr.is_empty() {
                reason.push_str(": ");
                reason.push_str(
                    &String::from_utf8_lossy(&outcome.output.stderr)
                        .lines()
                        .collect::<Vec<_>>()
                        .join(" | "),
                );
            }
            println!(
                "incomplete {source} {label}{corpus_note}{laws_note}: {reason} ({wall_ms:.3} ms)"
            );
            for line in String::from_utf8_lossy(&outcome.output.stdout).lines() {
                println!("  stdout: {line}");
            }
            println!("  repro: {repro}");
            return;
        }
        if let (Some(recorded), Some(detail)) = (&outcome.recorded, outcome.nondeterminism()) {
            println!(
                "fail {source} {label}{corpus_note}{laws_note}: nondeterministic, {detail} ({wall_ms:.3} ms)"
            );
            let lines = |name: &str, bytes: &[u8]| {
                for line in String::from_utf8_lossy(bytes).lines() {
                    println!("  {name}: {line}");
                }
            };
            println!("  recorded: passed");
            lines("recorded stdout", &recorded.stdout);
            lines("recorded stderr", &recorded.stderr);
            if outcome.output.status.success() {
                println!("  this run: passed");
            } else {
                println!(
                    "  this run: {}",
                    hirsel_launch::outcome_text(outcome.output.status)
                );
            }
            lines("stdout", &outcome.output.stdout);
            lines("stderr", &outcome.output.stderr);
            println!("  repro: {repro}");
            return;
        }
        let mut reason = if outcome.timed_out {
            "execution timed out".to_owned()
        } else if let Some(cause) = outcome
            .unobserved_laws()
            .filter(|_| outcome.output.status.success())
        {
            format!("laws unobserved, {cause}")
        } else {
            hirsel_launch::outcome_text(outcome.output.status)
        };
        if let Some((sweep, ordinal, problem)) = outcome.sweep_failure() {
            let point = ordinal.map_or_else(
                || format!("{} baseline", sweep.name()),
                |n| format!("{} #{n}", sweep.name()),
            );
            reason = format!("{point}: {}", problem.unwrap_or(&reason));
        }
        if !outcome.output.stderr.is_empty() {
            reason.push_str(": ");
            reason.push_str(
                &String::from_utf8_lossy(&outcome.output.stderr)
                    .lines()
                    .collect::<Vec<_>>()
                    .join(" | "),
            );
        }
        if let Some(sim) = &outcome.sim {
            println!(
                "FAILED {} [sim seed 0x{:016x} profile={} skew={}]",
                outcome.definition, sim.root_seed, sim.strategy, sim.skew_mode
            );
            println!("  reason: {reason} ({wall_ms:.3} ms)");
            if sim.minimized {
                println!(
                    "  minimized: {} -> {} preemptions ({} overrides, {} skews)",
                    sim.original_preemptions,
                    sim.minimized_preemptions,
                    sim.override_count,
                    sim.skew_count
                );
            }
            if !sim.interleaving.is_empty() {
                println!("  interleaving:");
                for line in &sim.interleaving {
                    println!("    {line}");
                }
            }
            for line in String::from_utf8_lossy(&outcome.output.stdout).lines() {
                println!("  stdout: {line}");
            }
            println!("  repro: {repro}");
            return;
        }
        println!("fail {source} {label}{corpus_note}{laws_note}: {reason} ({wall_ms:.3} ms)");
        for line in String::from_utf8_lossy(&outcome.output.stdout).lines() {
            println!("  stdout: {line}");
        }
        println!("  repro: {repro}");
    }

    fn stopped(&self, label: &str, error: &NativeStop, repro: &str) {
        if let NativeStop::ForeignRecording { site, .. } = error {
            eprintln!("{site}: recording refusal site");
            println!("fail executed {label}: {error}");
        } else {
            println!("fail executed {label}: {error} (time unavailable)");
        }
        println!("  repro: {repro}");
    }

    fn not_run(&self, label: &str) {
        println!("not run {label}: --fail-fast after an earlier failure");
    }

    fn finish(
        &self,
        json: bool,
        code: i32,
        summary: &Summary,
        rows: &[serde_json::Value],
        coverage: Option<&Report>,
        reach: Option<&(String, serde_json::Value)>,
        rebindings: Option<&hirsel_test_runner::test_run::DirRebindings>,
    ) -> Result<(), Box<dyn std::error::Error>> {
        if json {
            let report = json_report(code == 0, summary, rows, coverage, reach, rebindings);
            let mut env = Envelope::ok("test", ContractMode::Execute, Some(report));
            if code == 0 {
                env.outcome = Outcome::new("Passed", Effect::None);
            } else if code == 2 {
                env.fail_simple(
                    RefusalCode::NoTests,
                    ExitClass::Invalid,
                    DiagnosticKind::Input,
                    "no tests found",
                    RetryPolicy::None,
                    None,
                );
            } else {
                let diagnostics: Vec<Diagnostic> = diagnostics_from_rows(rows);
                let message = if summary.incomplete != 0 {
                    format!(
                        "{} failed, {} timed out, {} incomplete",
                        summary.failed, summary.timed_out, summary.incomplete
                    )
                } else {
                    format!("{} failed, {} timed out", summary.failed, summary.timed_out)
                };
                env.fail_with_exit(
                    code,
                    Refusal::new(
                        RefusalCode::TestFailed,
                        ExitClass::from_exit(code),
                        message,
                        RetryPolicy::None,
                        None,
                    ),
                    diagnostics,
                );
            }
            emit_test_envelope(env).map_err(|error| format!("write test report: {error}"))?;
        } else {
            if let Some(coverage) = coverage {
                print!("{}", coverage.text);
            }
            if let Some((text, _)) = reach {
                print!("{text}");
            }
            write_terminal(summary, &mut hirsel_guard::output::stdout().lock(), rows)
                .map_err(|error| format!("write test summary: {error}"))?;
        }
        Ok(())
    }
}
pub(crate) fn write_terminal(
    summary: &Summary,
    out: &mut impl Write,
    rows: &[serde_json::Value],
) -> io::Result<()> {
    if summary.incomplete == 0 {
        writeln!(
            out,
            "test result: {} passed, {} failed, {} timed out, {} cached, {} not run",
            summary.passed, summary.failed, summary.timed_out, summary.cached, summary.not_run
        )?;
    } else {
        writeln!(
            out,
            "test result: {} passed, {} failed, {} timed out, {} incomplete, {} cached, {} not run",
            summary.passed,
            summary.failed,
            summary.timed_out,
            summary.incomplete,
            summary.cached,
            summary.not_run
        )?;
    }
    for row in rows
        .iter()
        .filter(|row| row["passed"] == false && row["refusal"] == true)
    {
        let definition = row["definition"].as_str().unwrap();
        writeln!(out, "  refusal case {definition}")?;
    }
    write_failure_groups(out, rows)
}
