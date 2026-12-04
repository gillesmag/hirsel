use hirsel_cli_args::{CompilerOption as Opt, Request};
use hirsel_core_driver::{CheckProduct, NativeOptions};
use hirsel_core_ids::DefPath;
use hirsel_pkg::package_dir::TestRuns;
use hirsel_test_runner::test_run::link_only::stage;
use std::{io, sync::Arc};
pub(crate) fn requested(invocation: &Request<Opt>) -> io::Result<bool> {
    if !invocation.options.iter().any(|id| *id == Opt::LinkOnly) {
        return Ok(false);
    }
    for option in &invocation.options {
        let conflict = match option {
            Opt::Laws => "Laws",
            Opt::TestDebug => "TestDebug",
            Opt::Coverage => "Coverage",
            Opt::CoverageOut(_) => "CoverageOut",
            Opt::CoverageBase(_) => "CoverageBase",
            Opt::CoverageTargets(_) => "CoverageTargets",
            Opt::CoverageRuns => "CoverageRuns",
            Opt::Sim => "Sim",
            Opt::SimSeed(_) => "SimSeed",
            Opt::SimSeeds(_) => "SimSeeds",
            Opt::SeedBase(_) => "SeedBase",
            Opt::PropertyCorpus(_) => "PropertyCorpus",
            Opt::Replay => "Replay",
            Opt::TestJobs(_) => "TestJobs",
            Opt::TestTimeout(_) => "TestTimeout",
            Opt::ExplainTests | Opt::TestSince(_) => "ExplainTests",
            Opt::TestCache(_) => "TestCache",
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

/// Build each selected test. Release tests publish their recipes first; the
/// checked product is then dropped, so no assembly overlaps the checking
/// state (docs/implementation/release-memory.md, slice 1).
pub(crate) fn link_only(
    product: Arc<CheckProduct>,
    options: &NativeOptions,
    runs: &TestRuns,
    tests: &[DefPath],
    json: bool,
) -> i32 {
    let staged = tests
        .iter()
        .map(|test| stage(&product, options, runs, test))
        .collect::<Vec<_>>();
    drop(product);
    hirsel_core_driver::working_sets::release_unused_pages();
    let mut rows = Vec::new();
    let mut failed = tests.is_empty();
    for (test, staged) in tests.iter().zip(staged) {
        let stopped = staged
            .and_then(|staged| staged.link())
            .err()
            .map(|error| error.to_string());
        failed |= stopped.is_some();
        if json {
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
    if json {
        println!("{}", serde_json::json!({"linked": !failed, "tests": rows}));
    } else if tests.is_empty() {
        eprintln!("no tests found");
    }
    if tests.is_empty() {
        2
    } else {
        i32::from(failed)
    }
}
