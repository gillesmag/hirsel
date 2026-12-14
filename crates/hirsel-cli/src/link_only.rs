use hirsel_cli_args::{CompilerOption as Opt, Request};
use hirsel_core_driver::{CheckProduct, native::NativeOptions};
use hirsel_core_ids::DefPath;
use hirsel_pkg::package_dir::TestRuns;
use hirsel_test_runner::test_run::link_only::link_all;
use std::{io, sync::Arc};
pub(crate) fn requested(invocation: &Request<Opt>) -> io::Result<bool> {
    if !invocation.options.iter().any(|id| *id == Opt::LinkOnly) {
        return Ok(false);
    }
    for option in &invocation.options {
        let conflict = match option {
            Opt::Laws => "Laws",
            Opt::TestDebug | Opt::DebugReportBytes(_) => "TestDebug",
            Opt::Coverage => "Coverage",
            Opt::CoverageOut(_) => "CoverageOut",
            Opt::CoverageBase(_) => "CoverageBase",
            Opt::CoverageTargets(_) => "CoverageTargets",
            Opt::CoverageRuns => "CoverageRuns",
            Opt::Sim => "Sim",
            Opt::SimSeed(_) => "SimSeed",
            Opt::SimSeeds(_) => "SimSeeds",
            Opt::SimSkew(_) => "SimSkew",
            Opt::SimStrategy(_) => "SimStrategy",
            Opt::SimMinimize => "SimMinimize",
            Opt::NoSimMinimize => "NoSimMinimize",
            Opt::SimReplay(_) => "SimReplay",
            Opt::AllowBuildDrift => "AllowBuildDrift",
            Opt::AllowHostGrants => "AllowHostGrants",
            Opt::SeedBase(_) => "SeedBase",
            Opt::PropertyCorpus(_) => "PropertyCorpus",
            Opt::Replay => "Replay",
            Opt::TestJobs(_) => "TestJobs",
            Opt::TestTimeout(_) => "TestTimeout",
            Opt::ExplainTests | Opt::TestSince(_) => "ExplainTests",
            Opt::TestCache(_) => "TestCache",
            Opt::NoCacheWrite => "NoCacheWrite",
            Opt::TestOutputs(_) => "TestOutputs",
            Opt::Rerun => "Rerun",
            Opt::TestFailed => "TestFailed",
            Opt::FailFast => "FailFast",
            Opt::FailEach(_) => "FailEach",
            Opt::ListTests => "ListTests",
            Opt::TestBackend(engines) if engines.contains(',') || engines == "eval" => {
                "TestBackend"
            }
            Opt::Emulator(_) => "Emulator",
            Opt::Sysroot(_) => "Sysroot",
            Opt::LogicalChargeReport(_) => "LogicalChargeReport",
            Opt::Metrics(_) => "Metrics",
            _ => continue,
        };
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("test --link-only cannot be combined with {conflict}"),
        ));
    }
    Ok(true)
}

// Release tests publish their recipes first so the checked product drops before assembly.
pub(crate) fn link_only(
    product: Arc<CheckProduct>,
    options: &NativeOptions,
    runs: &TestRuns,
    tests: &[DefPath],
    json: bool,
) -> i32 {
    let linked = link_all(product, options, runs, tests);
    let mut rows = Vec::new();
    let mut failed = tests.is_empty();
    let mut diagnostics = Vec::new();
    for (test, outcome) in tests.iter().zip(linked) {
        let stopped = outcome.err().map(|error| error.to_string());
        failed |= stopped.is_some();
        if json {
            if let Some(error) = &stopped {
                diagnostics.push(hirsel_envelope::Diagnostic::error(
                    hirsel_envelope::DiagnosticKind::Refusal,
                    hirsel_envelope::RefusalCode::BuildRefused,
                    format!("{test}: {error}"),
                ));
            }
            rows.push(serde_json::json!({
                "definition": test.to_string(),
                "linked": stopped.is_none(),
                "stopped": stopped,
            }));
        } else if let Some(error) = stopped {
            println!("link failed {test}: {error}");
        } else {
            println!("linked {test}");
        }
    }
    let exit = if tests.is_empty() {
        2
    } else {
        i32::from(failed)
    };
    if json {
        let mut env = hirsel_envelope::Envelope::ok(
            "test",
            hirsel_envelope::ContractMode::Execute,
            Some(serde_json::json!({"linked": !failed, "tests": rows})),
        );
        if exit == 0 {
            env.outcome = hirsel_envelope::Outcome::new("Linked", hirsel_envelope::Effect::None);
        } else if tests.is_empty() {
            env.fail_simple(
                hirsel_envelope::RefusalCode::NoTests,
                hirsel_envelope::ExitClass::Invalid,
                hirsel_envelope::DiagnosticKind::Input,
                "no tests found",
                hirsel_envelope::RetryPolicy::None,
                None,
            );
        } else {
            env.fail_with_exit(
                exit,
                hirsel_envelope::Refusal::new(
                    hirsel_envelope::RefusalCode::BuildRefused,
                    hirsel_envelope::ExitClass::Negative,
                    "one or more tests failed to link",
                    hirsel_envelope::RetryPolicy::None,
                    None,
                ),
                diagnostics,
            );
        }
        let _ = crate::test_output::emit_test_envelope(env);
    } else if tests.is_empty() {
        eprintln!("no tests found");
    }
    exit
}
