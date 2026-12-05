//! A3: for each generated program (`hirsel_core_program_tests::differential`),
//! the in-process evaluator's report equals Cranelift's and LLVM's, in dev and
//! release, on outcome, failure causes and sites, `used`, the drop trace,
//! admissions and stderr bytes. Both backends run through the same separately
//! compiled C caller, so a same-backend caller cannot mask a register-packing
//! disagreement. The LLVM verifier checks every module LLVM compiles here.
//! The contract evaluator binary must report what the in-process evaluator
//! reports on the same programs (`contract_agrees`).
#![allow(dead_code)]
const NATIVE: hirsel_core_layout::Target = hirsel_core_layout::Target::X86_64Linux;
hirsel_guard::install!();
include!("../../hirsel-cranelift/tests/support/native.rs");

use hirsel_core_program_tests::{SourceProgram, combine, differential};

#[derive(Clone, Copy, Debug)]
enum Backend {
    Cranelift,
    Llvm,
}

struct Engine<'a> {
    program: &'a SourceProgram,
    backend: Backend,
}

impl NativeInput for Engine<'_> {
    fn module(&self) -> &c::Module {
        self.program
    }
    fn object(&self, optimize: bool, debug: bool, observing: bool) -> Vec<u8> {
        match self.backend {
            Backend::Cranelift => {
                self.program
                    .cranelift_object(NATIVE_TARGET, optimize, debug, observing)
            }
            Backend::Llvm => {
                let objects = self
                    .program
                    .llvm_texts(NATIVE, observing, debug)
                    .iter()
                    .map(|ir| {
                        verify_ir(ir);
                        hirsel_llvm_lazy::compile_ir_for_target(ir, optimize, NATIVE).unwrap()
                    })
                    .collect::<Vec<_>>();
                combine(&objects, NATIVE)
            }
        }
    }
    fn sites(&self) -> Vec<u64> {
        self.program.sites.clone()
    }
}

/// The LLVM verifier (`LLVMVerifyModule`) on emitted IR text.
fn verify_ir(ir: &str) {
    use llvm_sys::{
        analysis::{LLVMVerifierFailureAction, LLVMVerifyModule},
        core::*,
        ir_reader::LLVMParseIRInContext2,
    };
    use std::{ffi::CStr, ptr};
    // SAFETY: all LLVM objects are owned in this scope; parse consumes the copied buffer.
    unsafe {
        let context = LLVMContextCreate();
        let buffer = LLVMCreateMemoryBufferWithMemoryRangeCopy(
            ir.as_ptr().cast(),
            ir.len(),
            c"differential".as_ptr(),
        );
        let mut module = ptr::null_mut();
        let mut error = ptr::null_mut();
        let parsed = LLVMParseIRInContext2(context, buffer, &mut module, &mut error);
        let valid = parsed == 0
            && LLVMVerifyModule(
                module,
                LLVMVerifierFailureAction::LLVMReturnStatusAction,
                &mut error,
            ) == 0;
        let message = if error.is_null() {
            String::new()
        } else {
            let s = CStr::from_ptr(error).to_string_lossy().into_owned();
            LLVMDisposeMessage(error);
            s
        };
        if !module.is_null() {
            LLVMDisposeModule(module);
        }
        LLVMContextDispose(context);
        assert!(valid, "LLVM verifier: {message}\n{ir}");
    }
}

/// The program `seed` names, lowered, and its runs as entry and argument words.
fn lower(
    seed: u64,
) -> (
    differential::Program,
    SourceProgram,
    Vec<(FuncId, Vec<u64>)>,
) {
    let generated = differential::generate(seed);
    let (program, names) = SourceProgram::lower(&generated.source, None);
    wf::module(&program).unwrap_or_else(|e| {
        panic!(
            "seed {seed}: generated module is not well formed: {e}\n{}",
            generated.source
        )
    });
    let runs = generated
        .runs
        .iter()
        .map(|(name, args)| {
            let f = *names
                .get(name)
                .unwrap_or_else(|| panic!("seed {seed}: no entry {name}"));
            let signature = &program.signatures[program.functions[f.index()].signature.index()];
            let words = signature
                .params
                .iter()
                .zip(args)
                .map(|(p, a)| {
                    let Param::Value(t) = p else {
                        panic!("seed {seed}: {name} takes a scalar")
                    };
                    eval::scalar(*t, a)
                })
                .collect();
            (f, words)
        })
        .collect();
    (generated, program, runs)
}

/// The resident `hirsel-core-contract-eval` (`HIRSEL_CONTRACT_EVAL`): one
/// JSON request per line on stdin, one report per line on stdout.
struct ContractEval {
    _child: std::process::Child,
    stdin: std::process::ChildStdin,
    stdout: std::io::BufReader<std::process::ChildStdout>,
}

impl ContractEval {
    fn start() -> Self {
        use std::process::Stdio;
        // Buck gives the binary relative to the workspace root.
        let binary = hirsel_core_program_tests::repo()
            .join(std::env::var_os("HIRSEL_CONTRACT_EVAL").expect("HIRSEL_CONTRACT_EVAL"));
        let mut child = Command::new(binary)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .expect("contract evaluator");
        Self {
            stdin: child.stdin.take().unwrap(),
            stdout: std::io::BufReader::new(child.stdout.take().unwrap()),
            _child: child,
        }
    }
    fn ask(&mut self, request: &serde_json::Value) -> serde_json::Value {
        use std::io::{BufRead, Write};
        writeln!(self.stdin, "{request}").expect("contract evaluator request");
        let mut line = String::new();
        self.stdout
            .read_line(&mut line)
            .expect("contract evaluator report");
        serde_json::from_str(&line).unwrap_or_else(|e| panic!("contract evaluator: {e}: {line}"))
    }
}

/// 04 #10: the contract evaluator, which checks and joins from a manifest
/// itself, reports what the in-process evaluator reports on the same closed
/// entries and settings (scrambled NaNs, its instruction budget, no root
/// limit, no cleanup trace): outcome, `used`, stdout and stderr bytes, and
/// which failure causes carry a site.
fn contract_agrees(contract: &mut ContractEval, generated: &differential::Program) {
    let closed = generated.closed();
    let (program, names) = SourceProgram::lower(&closed, None);
    let files = tempfile::tempdir().unwrap();
    let main = files.path().join("main.hirsel");
    fs::write(&main, &closed).unwrap();
    let manifest = files.path().join("inputs.json");
    let core = hirsel_core_program_tests::repo().join("core/core");
    let inputs = hirsel_core_program_tests::source_manifest(&closed, main, &core, "main");
    fs::write(&manifest, serde_json::to_vec(&inputs).unwrap()).unwrap();
    for k in 0..generated.runs.len() {
        let name = format!("closed{k}");
        let f = names[&name];
        let signature = &program.signatures[program.functions[f.index()].signature.index()];
        let (report, _) = eval::run_entry_with_grants(
            &program,
            f,
            &[],
            u64::MAX,
            eval::Nans::Scrambled,
            None,
            1_000_000_000,
            &eval::Revisions::new(),
            eval::EntryObservations {
                events: false,
                cleanup_trace: false,
            },
            &program.sites,
            None,
            None,
            None,
            None,
        );
        let outcome = match report.outcome {
            Outcome::Returned(values) => serde_json::json!({"kind":"returned", "values":
                signature.results.iter().zip(values).map(|(&t, x)| eval::observed(t, x)).collect::<Vec<_>>()}),
            Outcome::Failed(causes) => serde_json::json!({"kind":"failed", "causes":causes}),
            Outcome::Stopped(name) => serde_json::json!({"kind":"stopped", "name":name}),
        };
        let expected = serde_json::json!({"outcome":outcome, "used":report.used,
            "stdout":report.stdout, "stderr":report.stderr,
            "sited":report.sites.iter().map(Option::is_some).collect::<Vec<_>>()});
        let answer = contract.ask(&serde_json::json!({
            "manifest": manifest.to_str().unwrap(),
            "entry": format!("app@1/main/{name}"),
        }));
        let actual = serde_json::json!({"outcome":answer["outcome"], "used":answer["used"],
            "stdout":answer["stdout"], "stderr":answer["stderr"],
            "sited":answer["cause_sites"].as_array().map(|s| s.iter().map(|x| !x.is_null()).collect::<Vec<_>>())});
        assert_eq!(actual, expected, "{name}: contract evaluator {answer}");
    }
}

/// Every engine and build agrees with the evaluator on every seed; the
/// failures name each disagreeing seed, engine and build.
fn agree(seeds: impl IntoIterator<Item = u64>) {
    let mut failures = Vec::new();
    let mut count = 0;
    let mut contract = ContractEval::start();
    // Which edges the oracle reached, so a generator that stops failing shows.
    let mut tally = std::collections::BTreeMap::<String, usize>::new();
    for seed in seeds {
        let attempt = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| lower(seed)));
        let (generated, program, runs) = match attempt {
            Ok(lowered) => lowered,
            Err(error) => {
                failures.push(format!("seed {seed}: generator: {}", panic_text(&error)));
                continue;
            }
        };
        count += runs.len();
        let attempt = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            contract_agrees(&mut contract, &generated)
        }));
        if let Err(error) = attempt {
            failures.push(format!(
                "seed {seed} contract evaluator: {}\n{}",
                panic_text(&error),
                generated.closed()
            ));
        }
        for (f, args) in &runs {
            let report = eval::run_injected(&program, *f, args, 1_000_000, None);
            let kind = match &report.outcome {
                Outcome::Returned(_) => "returned".to_string(),
                Outcome::Failed(causes) => causes.join(","),
                Outcome::Stopped(_) => "stopped".to_string(),
            };
            *tally.entry(kind).or_default() += 1;
            if !report.trace.is_empty() {
                *tally.entry("drop trace".into()).or_default() += 1;
            }
        }
        for backend in [Backend::Cranelift, Backend::Llvm] {
            let engine = Engine {
                program: &program,
                backend,
            };
            for optimize in [false, true] {
                let attempt = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    execute_reports_checked(
                        &engine,
                        &runs,
                        optimize,
                        1_000_000,
                        None,
                        None,
                        NativeCheck::Differential,
                    )
                }));
                if let Err(error) = attempt {
                    failures.push(format!(
                        "seed {seed} {backend:?} {}: {}\n{}",
                        if optimize { "release" } else { "dev" },
                        panic_text(&error),
                        generated.source
                    ));
                }
            }
        }
    }
    println!("native differential runs: {count}; evaluator outcomes: {tally:?}");
    assert!(failures.is_empty(), "{}", failures.join("\n\n"));
}

fn panic_text(error: &Box<dyn std::any::Any + Send>) -> String {
    error
        .downcast_ref::<String>()
        .cloned()
        .or_else(|| error.downcast_ref::<&str>().map(|s| s.to_string()))
        .unwrap_or_else(|| "non-string panic".into())
}

/// The PR smoke runs the fixed seeds, which lead with every failure-sites
/// shape. The sentinel campaign is this same test with
/// `HIRSEL_DIFFERENTIAL_SEEDS` set: that many seeds, starting at
/// `HIRSEL_DIFFERENTIAL_FIRST` (default: just after the smoke set).
#[test]
fn native_differential_smoke() {
    let read = |name: &str| std::env::var(name).ok().map(|v| v.parse::<u64>().unwrap());
    match read("HIRSEL_DIFFERENTIAL_SEEDS") {
        None => agree(differential::SMOKE_SEEDS),
        Some(count) => {
            let first = read("HIRSEL_DIFFERENTIAL_FIRST").unwrap_or(differential::SMOKE_SEEDS.end);
            agree(first..first + count)
        }
    }
}
