//! G2: for each generated program (`hirsel_core_program_tests::differential`),
//! the wasm32 compute module the pinned kit links agrees with the in-process
//! evaluator on every run's outcome: returned words, or the failure's cause
//! kinds in chain order. This covers the A3 shapes plus `bound steps`
//! accounts that run out between step-free calls and checked operations, and
//! recursion that ends in `Stack` (W7), which the native leg cannot run because
//! it calls from a C thread with no task stack.
//!
//! The depth a build raises `Stack` at is its own (W7.5), so `Stack` runs
//! compare by cause kind only, at depths far inside or far past every build's
//! stack.
//!
//! Each million-level recursion also runs under a root step bound of
//! [`STEPS`]. The evaluator has a constant's root bound (MEM-34), which stops
//! the run, and a compute call's is a task's (MEM-30), so these runs state
//! their outcome by hand from budgets.md: each level's call takes a step, so
//! the run fails with primary cause `OutOfTime` long before any stack runs
//! out, and `bounded`'s `bound steps 1000000000` reserves more than the root
//! has left, so its body does not run and it returns `e.steps`.
#![allow(dead_code)]
#[path = "../../hirsel-core-driver/examples/wasm_parity/classify.rs"]
mod classify;
#[path = "../../hirsel-core-driver/examples/wasm_parity/exec.rs"]
mod exec;
#[path = "../../hirsel-core-driver/examples/wasm_parity/wasm.rs"]
mod wasm;
hirsel_guard::install!();

use exec::{CallSpec, Outcome, describe_outcome, run_eval};
use hirsel_core_driver::compute::{ComputeKit, ComputeProfile};
use hirsel_core_eval as eval;
use hirsel_core_ir::{Identity, Param};
use hirsel_core_program_tests::{SourceProgram, differential};
use std::collections::BTreeSet;

/// The wasm_parity default: 64 MiB of memory, a 512 KiB stack.
const PROFILE: ComputeProfile = ComputeProfile {
    memory_pages: 1024,
    stack_bytes: 512 * 1024,
    cleanup_bytes: 32 * 1024,
};
/// The native leg's root byte allowance.
const LIMIT: u64 = 1_000_000;
/// What a budget entry returns when its account runs out (`differential`).
const REFUSED: u64 = 1_000_000_007;
/// The root step bound of the step runs: far below a million levels' calls.
const STEPS: u64 = 8;
/// `bounded`'s reservation (`differential`), which it returns when refused.
const RESERVED: u64 = 1_000_000_000;

/// Which outcomes the oracle reached, so a generator or harness that stops
/// reaching an edge fails instead of passing vacuously.
#[derive(Default)]
struct Reached {
    stack: usize,
    refused: usize,
    /// Budget runs whose account covered the body: returned or failed.
    covered: usize,
    failed: usize,
    returned: usize,
    /// Step runs that exhausted the root bound, and those refused a
    /// reservation from it.
    out_of_time: usize,
    reserve_refused: usize,
}

fn kit() -> ComputeKit {
    // Buck gives the installation relative to the workspace root.
    let install = hirsel_core_program_tests::repo()
        .join(std::env::var_os("HIRSEL_COMPUTE_INSTALL").expect("HIRSEL_COMPUTE_INSTALL"));
    ComputeKit::open(&install.join("compute")).expect("compute kit")
}

/// Every run of seed `seed` agrees; the error names each disagreement.
fn agree(seed: u64, kit: &ComputeKit, reached: &mut Reached) -> Result<(), String> {
    let generated = differential::generate(seed);
    let (program, names) = SourceProgram::lower(&generated.source, None);
    hirsel_core_ir::wf::module(&program)
        .map_err(|e| format!("generated module is not well formed: {e}"))?;
    let mut calls = Vec::new();
    let mut exports = BTreeSet::<Identity>::new();
    for (name, args) in generated.runs.iter().chain(&generated.stack_runs) {
        let func = *names.get(name).ok_or_else(|| format!("no entry {name}"))?;
        let f = &program.functions[func.index()];
        let signature = &program.signatures[f.signature.index()];
        let args = signature
            .params
            .iter()
            .zip(args)
            .map(|(p, a)| match p {
                Param::Value(t) => Ok(eval::scalar(*t, a)),
                _ => Err(format!("{name} takes a scalar")),
            })
            .collect::<Result<Vec<u64>, String>>()?;
        exports.insert(program.identity(f.instance));
        calls.push(CallSpec {
            label: format!("{name}({})", args_text(&args)),
            func,
            args,
            limit: LIMIT,
            steps: u64::MAX,
        });
    }
    // The step runs, after the evaluator's: their outcome is stated by hand.
    let plain = calls.len();
    let step_runs: Vec<CallSpec> = calls
        .iter()
        .filter(|call| call.args == [1_000_000])
        .map(|call| CallSpec {
            label: format!("steps {STEPS}: {}", call.label),
            steps: STEPS,
            ..call.clone()
        })
        .collect();
    calls.extend(step_runs);
    let exports: Vec<Identity> = exports.into_iter().collect();
    let expected = run_eval(&program, &calls[..plain]);
    let actual: Vec<Outcome> = wasm::run_wasm_module(&program, &exports, &calls, kit, PROFILE)
        .map_err(|e| format!("wasm32: {e}"))?
        .into_iter()
        .map(|o| o.outcome)
        .collect();
    let mut disagreements = Vec::new();
    for (call, w) in calls[plain..].iter().zip(&actual[plain..]) {
        let refused = call.label.contains("bounded");
        let agrees = match w {
            Outcome::Returned(v) if refused => v == &[RESERVED],
            Outcome::Failed(kinds) if !refused => {
                kinds.first().map(|c| c.kind) == Some(exec::cause_code("OutOfTime"))
            }
            _ => false,
        };
        match (agrees, refused) {
            (false, _) => disagreements.push(format!(
                "{}: wasm32 {}, expected {}",
                call.label,
                describe_outcome(w),
                if refused {
                    format!("returned {RESERVED}")
                } else {
                    "primary cause OutOfTime".into()
                }
            )),
            (true, true) => reached.reserve_refused += 1,
            (true, false) => reached.out_of_time += 1,
        }
    }
    for ((call, e), w) in calls.iter().zip(&expected).zip(&actual) {
        match e {
            Outcome::Failed(kinds)
                if kinds.first().map(|c| c.kind) == Some(exec::cause_code("Stack")) =>
            {
                reached.stack += 1
            }
            Outcome::Failed(_) => reached.failed += 1,
            Outcome::Returned(_) => reached.returned += 1,
            Outcome::Stopped(_) => {}
        }
        if call.label.starts_with("budget") {
            match e {
                Outcome::Returned(v) if v[0] >= REFUSED && v[0] - REFUSED <= 64 => {
                    reached.refused += 1
                }
                Outcome::Returned(_) | Outcome::Failed(_) => reached.covered += 1,
                Outcome::Stopped(_) => {}
            }
        }
        if !exec::outcomes_match(e, w) {
            disagreements.push(format!(
                "{}: eval {}, wasm32 {}",
                call.label,
                describe_outcome(e),
                describe_outcome(w)
            ));
        }
    }
    if disagreements.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "{}\n{}",
            disagreements.join("\n"),
            generated.source
        ))
    }
}

fn args_text(args: &[u64]) -> String {
    args.iter()
        .map(|a| a.to_string())
        .collect::<Vec<_>>()
        .join(", ")
}

fn panic_text(error: &Box<dyn std::any::Any + Send>) -> String {
    error
        .downcast_ref::<String>()
        .cloned()
        .or_else(|| error.downcast_ref::<&str>().map(|s| s.to_string()))
        .unwrap_or_else(|| "non-string panic".into())
}

/// The PR smoke runs the fixed seeds, which lead with every shape; with
/// `HIRSEL_DIFFERENTIAL_SEEDS` set it runs that many seeds from
/// `HIRSEL_DIFFERENTIAL_FIRST` (default: just after the smoke set).
#[test]
fn wasm_differential_smoke() {
    let read = |name: &str| std::env::var(name).ok().map(|v| v.parse::<u64>().unwrap());
    let seeds = match read("HIRSEL_DIFFERENTIAL_SEEDS") {
        None => differential::SMOKE_SEEDS,
        Some(count) => {
            let first = read("HIRSEL_DIFFERENTIAL_FIRST").unwrap_or(differential::SMOKE_SEEDS.end);
            first..first + count
        }
    };
    let kit = kit();
    let mut reached = Reached::default();
    let mut failures = Vec::new();
    for seed in seeds {
        let attempt = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            agree(seed, &kit, &mut reached)
        }));
        match attempt {
            Ok(Ok(())) => {}
            Ok(Err(e)) => failures.push(format!("seed {seed}: {e}")),
            Err(e) => failures.push(format!("seed {seed}: {}", panic_text(&e))),
        }
    }
    println!(
        "wasm differential: {} returned, {} failed, {} Stack; budget runs: {} refused, {} covered; \
         step runs: {} OutOfTime, {} reservations refused",
        reached.returned,
        reached.failed,
        reached.stack,
        reached.refused,
        reached.covered,
        reached.out_of_time,
        reached.reserve_refused
    );
    assert!(failures.is_empty(), "{}", failures.join("\n\n"));
    assert!(
        reached.stack > 0
            && reached.refused > 0
            && reached.covered > 0
            && reached.failed > 0
            && reached.out_of_time > 0
            && reached.reserve_refused > 0,
        "the seeds reach no Stack, no refused or no covered budget, no failure, \
         or no root step exhaustion or refused reservation"
    );
}

#[path = "support/spans.rs"]
mod spans;

#[test]
fn span_residue_wasm_parity() {
    let (program, names) = SourceProgram::lower(spans::SOURCE, None);
    let func = names["probe"];
    let calls: Vec<_> = spans::CASES
        .iter()
        .map(|&(which, p, _)| CallSpec {
            label: format!("probe({which},{p})"),
            func,
            args: vec![which, p],
            limit: LIMIT,
            steps: u64::MAX,
        })
        .collect();
    let exports = [program.identity(program.functions[func.index()].instance)];
    let expected = wasm::run_eval_observed(&program, &calls);
    let mut planned = (*program).clone();
    hirsel_core_ir::residue::specialize(&mut planned, Some(&[func, names["public_read"]]));
    let actual = wasm::run_wasm_module(&planned, &exports, &calls, &kit(), PROFILE).unwrap();
    assert_eq!(actual.len(), calls.len());
    for ((call, want), got) in calls.iter().zip(expected).zip(actual) {
        assert!(want.matches(&got), "{}: {want:?} vs {got:?}", call.label);
    }
}
