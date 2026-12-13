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

include!("support/cores.rs");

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

/// A generated program, lowered, and its runs as entry and argument words.
fn lower(
    generated: differential::Program,
) -> (
    differential::Program,
    SourceProgram,
    Vec<(FuncId, Vec<u64>)>,
) {
    let seed = generated.seed;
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
            std::borrow::Cow::Borrowed(&program),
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
                signature.results.iter().zip(values).map(|(&t, x)| eval::observed(t.ty(), x)).collect::<Vec<_>>()}),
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

/// Every engine and build agrees with the evaluator on every seed, and the
/// evaluator meets every outcome the generator fixed; the failures name each
/// disagreeing seed, engine and build.
fn agree(seeds: impl IntoIterator<Item = u64>) {
    let mut failures = Vec::new();
    let mut count = 0;
    let mut contract = ContractEval::start();
    // Which edges the oracle reached, so a generator that stops failing shows.
    let mut tally = std::collections::BTreeMap::<String, usize>::new();
    for seed in seeds {
        let attempt = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            lower(differential::generate(seed))
        }));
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
        let mut outcomes = Vec::new();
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
            outcomes.push(report.outcome);
        }
        failures.extend(generated.unmet(|k| &outcomes[k]));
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
            assert!(
                count > 0,
                "HIRSEL_DIFFERENTIAL_SEEDS=0 requests no seeds; a campaign needs at least one"
            );
            let first = read("HIRSEL_DIFFERENTIAL_FIRST").unwrap_or(differential::SMOKE_SEEDS.end);
            agree(first..first + count)
        }
    }
}

#[test]
fn sealed_builders_publish_and_refund_to_the_original_payer() {
    let source = r#"
@compact(u16)
type Note { body: Text }

fn handoff[in r](take b: Builder[Note, in r]) -> Note in r {
    finish_trim(take b)
}

fn destination() -> u64 {
    match (bound bytes 64 {
        region r {
            let made = build_in(
                r, bytes 64,
                fn(mut d: Dest[Note]) -> Result[Child[Note], BuildError] {
                    dest.put(mut d, Note(body: "hi"))
                },
            )
            match made {
                Ok(take b) => match (bound bytes 0 { handoff(take b) }) {
                    Ok(note) => {
                        let after = text.copy_in(r, "123456789012345678901234567890123456789012345678")
                        text.len(note.body) * 100 + text.len(after)
                    },
                    Error(_) => 901,
                },
                Error(_) => 902,
            }
        }
    }) {
        Ok(v) => v,
        Error(_) => 903,
    }
}

fn streaming() -> u64 {
    match (bound bytes 64 {
        region r {
            let made = build_stream_in(
                r, bytes 64,
                fn(take w: Writer[Note, in r]) -> Result[Child[Note], BuildError] {
                    emit(take w, Note(body: "bye"))
                },
            )
            match made {
                Ok(take b) => match (bound bytes 0 { handoff(take b) }) {
                    Ok(note) => {
                        let after = text.copy_in(r, "123456789012345678901234567890123456789012345678")
                        text.len(note.body) * 100 + text.len(after)
                    },
                    Error(_) => 901,
                },
                Error(_) => 902,
            }
        }
    }) {
        Ok(v) => v,
        Error(_) => 903,
    }
}
"#;
    let (program, names) = SourceProgram::lower(source, None);
    wf::module(&program).unwrap();
    let runs = [(names["destination"], vec![]), (names["streaming"], vec![])];
    let reports: Vec<_> = runs
        .iter()
        .zip([248, 348])
        .map(|((f, args), expected)| {
            let report = eval::run(&program, *f, args, 64);
            assert_eq!(report.outcome, Outcome::Returned(vec![expected]));
            assert_eq!(report.used, 0);
            report
        })
        .collect();
    for backend in [Backend::Cranelift, Backend::Llvm] {
        let engine = Engine {
            program: &program,
            backend,
        };
        execute_reports_checked(
            &engine,
            &runs,
            false,
            64,
            None,
            Some(&reports),
            NativeCheck::Exact,
        );
    }
}

#[test]
fn wire_net_info_loopback_reports_portable_tcp_metrics_llvm() {
    let (program, names) =
        SourceProgram::lower(hirsel_core_program_tests::wire_net_info::SOURCE, None);
    wf::module(&program).unwrap();
    let engine = Engine {
        program: &program,
        backend: Backend::Llvm,
    };
    let scratch = NativeArtifacts::new();
    std::fs::write(
        scratch.path().join("input.o"),
        engine.object(false, false, false),
    )
    .unwrap();
    let symbol = program
        .identity(program.functions[names["wire_info"].index()].instance)
        .symbol();
    let source = format!(
        r#"
#include <stdint.h>
#include <assert.h>
#include "hirsel_core_rt.h"
{binding}
{sites}
typedef struct {{ uint64_t value; uint8_t status; }} WireResult;
extern WireResult {symbol}(HirselCoreContext *, uint64_t, uint64_t, uint64_t);
static uint8_t entry(HirselCoreContext *ctx, const HirselCoreProcessConfig *cfg, HirselCoreMainResult *out) {{
    (void)cfg; (void)out;
    WireResult r={symbol}(ctx,1,2,0);
    assert(r.status==0 && r.value==42);
    return 0;
}}
int main(void) {{ assert(hirsel_core_run(wire_config(),entry)==0); return 0; }}
"#,
        binding = hirsel_core_program_tests::wire_socket::BINDINGS,
        sites = program.site_bindings()
    );
    let executable = link_program(&scratch, &source);
    let output = std::process::Command::new(executable).output().unwrap();
    assert!(
        output.status.success(),
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn p3_tcp_options_native_cranelift_and_llvm() {
    let source = r#"
fn p3_native(n: Net, c: Clock) -> u64 waits {
    let _ = c
    let listener_opts = TcpOptions(
        nodelay: false,
        quick_ack: false,
        keepalive: Some(TcpKeepalive(idle_s: 30, interval_s: 5, count: 3)),
        user_timeout_ms: 5000,
        notsent_lowat: 16384,
        recv_bytes: 0,
        send_bytes: 0,
        busy_poll_us: 0,
        stamps: None,
    )
    let (listener0, local_addr) = result.unwrap(
        host.listen_with(n, Addr(ip: V4(127, 0, 0, 1), port: 0), 16, listener_opts),
    )
    let mut listener = listener0

    // Law 1: default connect_with yields nodelay == true, notsent_lowat == 0.
    let client = result.unwrap(host.connect_with(n, local_addr, net.tcp_defaults(), Never))
    let (server0, _peer) = result.unwrap(host.accept(mut listener, Never))
    let mut server = server0
    let ceff = result.unwrap(net.tcp_options(client))
    if !ceff.nodelay || ceff.notsent_lowat != 0 { return 1 }

    // Listener options propagate to accepted server socket and read back accurately.
    let seff = result.unwrap(net.tcp_options(server))
    if seff.nodelay || seff.notsent_lowat != 16384 { return 2 }
    match seff.keepalive {
        Some(ka) => {
            if ka.idle_s != 30 || ka.interval_s != 5 || ka.count != 3 { return 3 }
        },
        None => return 4,
    }

    // Live updates via tcp_set_option + tcp_quick_ack on ReadHalf.
    let Ok(()) = host.tcp_set_option(mut server, Nodelay(true)) else { return 5 }
    let Ok(()) = host.tcp_set_option(mut server, NotsentLowat(8192)) else { return 6 }
    let Ok(()) = host.tcp_set_option(mut server, Keepalive(None)) else { return 7 }
    let seff2 = result.unwrap(net.tcp_options(server))
    if !seff2.nodelay || seff2.notsent_lowat != 8192 { return 8 }
    match seff2.keepalive {
        Some(_) => return 9,
        None => (),
    }
    let (sr0, sw) = net.split(take server)
    let mut sr = sr0
    if seff2.quick_ack_supported {
        let Ok(()) = host.tcp_quick_ack(mut sr) else { return 10 }
    }
    let _ = take sr
    let _ = take sw
    let _ = take client

    // Law 2: default host.net.busy_poll_us = 0 refuses busy_poll_us > 0 with Exhausted.
    let busy_opts = TcpOptions(
        nodelay: true,
        quick_ack: false,
        keepalive: None,
        user_timeout_ms: 0,
        notsent_lowat: 0,
        recv_bytes: 0,
        send_bytes: 0,
        busy_poll_us: 10,
        stamps: None,
    )
    let busy_refused = match host.connect_with(n, local_addr, busy_opts, Never) {
        Error(Exhausted) => true,
        _ => false,
    }
    if !busy_refused { return 11 }

    // Law 3: SocketCeiling refuses tuned options with Denied, allows defaults, and never widens.
    let mut strict_rules: List[Rule] = list.new()
    list.push(
        mut strict_rules,
        Rule(dir: Connect, prefix: V4(127, 0, 0, 1), bits: 32, ports: (1, 65535), reach: Any),
    )
    list.push(
        mut strict_rules,
        SocketCeiling(
            max_recv_bytes: 0,
            max_send_bytes: 0,
            max_busy_poll_us: 0,
            allow_tcp_tuning: false,
            allow_sw_stamps: false,
            allow_hw_stamps: false,
        ),
    )
    let strict = result.unwrap(net.narrow(n, strict_rules))
    let mut child_rules: List[Rule] = list.new()
    list.push(
        mut child_rules,
        Rule(dir: Connect, prefix: V4(127, 0, 0, 1), bits: 32, ports: (1, 65535), reach: Any),
    )
    let strict_child = result.unwrap(net.narrow(strict, child_rules))
    let denied = match host.connect_with(strict_child, local_addr, listener_opts, Never) {
        Error(Denied) => true,
        _ => false,
    }
    if !denied { return 12 }
    let Ok(def_sock) = host.connect_with(strict_child, local_addr, net.tcp_defaults(), Never) else {
        return 13
    }
    let Ok((acc_sock, _)) = host.accept(mut listener, Never) else { return 14 }
    let _ = take def_sock
    let _ = take acc_sock
    let _ = take listener
    42
}
"#;
    let (program, names) = SourceProgram::lower(source, None);
    wf::module(&program).unwrap();
    let symbol = program
        .identity(program.functions[names["p3_native"].index()].instance)
        .symbol();
    for backend in [Backend::Cranelift, Backend::Llvm] {
        let engine = Engine {
            program: &program,
            backend,
        };
        let scratch = NativeArtifacts::new();
        fs::write(
            scratch.path().join("input.o"),
            engine.object(false, false, false),
        )
        .unwrap();
        let caller = format!(
            r#"
#include <stdint.h>
#include <stdio.h>
#include <assert.h>
#include "hirsel_core_rt.h"
{binding}
{sites}
typedef struct {{ uint64_t value; uint8_t status; }} WireResult;
extern WireResult {symbol}(HirselCoreContext *, uint64_t, uint64_t, uint64_t);
static uint8_t entry(HirselCoreContext *ctx, const HirselCoreProcessConfig *cfg, HirselCoreMainResult *out) {{
    (void)cfg; (void)out;
    WireResult r = {symbol}(ctx, 1, 2, 0);
    if (r.status != 0 || r.value != 42) {{
        fprintf(stderr, "p3_native failed: status=%d value=%llu\n", r.status, (unsigned long long)r.value);
        return 1;
    }}
    return 0;
}}
int main(void) {{ assert(hirsel_core_run(wire_config(), entry) == 0); return 0; }}
"#,
            binding = hirsel_core_program_tests::wire_socket::BINDINGS,
            sites = program.site_bindings(),
        );
        let executable = link_program(&scratch, &caller);
        let output = std::process::Command::new(executable).output().unwrap();
        assert!(
            output.status.success(),
            "backend={backend:?}\n{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

#[test]
fn p3_tcp_stamps_native_cranelift_and_llvm() {
    let source = r#"
fn p3_stamps_native(n: Net, c: Clock) -> u64 waits {
    // 1. Default host.net.hw_timestamps = false refuses Hardware with Exhausted.
    let hw_opts = TcpOptions(
        nodelay: true,
        quick_ack: false,
        keepalive: None,
        user_timeout_ms: 0,
        notsent_lowat: 0,
        recv_bytes: 0,
        send_bytes: 0,
        busy_poll_us: 0,
        stamps: Some(Stamps(
            clock: c,
            domain: Hardware,
            mask: TimestampMask(rx: true, tx_sched: false, tx_sw: false, tx_hw: false, tx_ack: false),
        )),
    )
    let hw_refused = match host.listen_with(n, Addr(ip: V4(127u8, 0u8, 0u8, 1u8), port: 0u16), 8u16, hw_opts) {
        Error(Exhausted) => true,
        _ => false,
    }
    if !hw_refused { return 1 }

    // 2. Unstamped socket refuses recv_stamped with Other(22).
    let (plain_l0, plain_addr) = result.unwrap(
        host.listen_with(n, Addr(ip: V4(127u8, 0u8, 0u8, 1u8), port: 0u16), 8u16, net.tcp_defaults()),
    )
    let mut plain_l = take plain_l0
    let plain_c = result.unwrap(host.connect_with(n, plain_addr, net.tcp_defaults(), Never))
    let (plain_s, _) = result.unwrap(host.accept(mut plain_l, Never))
    let (plain_r0, plain_w) = net.split(take plain_s)
    let mut plain_r = take plain_r0
    let mut plain_buf: Bytes = list.with_capacity(64)
    let invalid_recv = match host.recv_stamped(mut plain_r, mut plain_buf, 64u64, Never) {
        Error(Other(code)) => code == 22u32,
        _ => false,
    }
    let _ = take plain_r
    let _ = take plain_w
    let _ = take plain_c
    let _ = take plain_l
    if !invalid_recv { return 2 }

    // 3. Software RX + TX timestamps on SharedReceive via note channel wakeups (Linux)
    //    or honest Other(OPTION_UNSUPPORTED) refusal (Darwin).
    let stamp_opts = TcpOptions(
        nodelay: true,
        quick_ack: false,
        keepalive: None,
        user_timeout_ms: 0,
        notsent_lowat: 0,
        recv_bytes: 0,
        send_bytes: 0,
        busy_poll_us: 0,
        stamps: Some(Stamps(
            clock: c,
            domain: Software,
            mask: TimestampMask(rx: true, tx_sched: true, tx_sw: true, tx_hw: false, tx_ack: true),
        )),
    )
    let (l0, addr) = match host.listen_with(n, Addr(ip: V4(127u8, 0u8, 0u8, 1u8), port: 0u16), 8u16, stamp_opts) {
        Ok(take pair) => take pair,
        Error(Other(code)) => {
            if code == net.OPTION_UNSUPPORTED { return 77 } else { return 30 }
        },
        Error(_) => return 31,
    }
    let mut l = take l0
    let client = result.unwrap(host.connect_with(n, addr, stamp_opts, Never))
    let (server, _) = result.unwrap(host.accept(mut l, Never))

    let (cr, cw) = net.split(take client)
    let (sr, sw) = net.split(take server)

    let (tx_note, rx_note): (Sender[u64], Receiver[u64]) = channel.new(16)
    let mut set = result.unwrap(host.shared_receive(tx_note, 999u64))
    result.unwrap(host.shared_add(mut set, take cr, 1u64))
    result.unwrap(host.shared_add_writer(mut set, take cw, 1u64))
    result.unwrap(host.shared_add(mut set, take sr, 2u64))
    result.unwrap(host.shared_add_writer(mut set, take sw, 2u64))

    let mut rc: u64 = 77

    // Stamped send from client (key 1): 11 bytes -> seq == 10.
    let (sent1, seq1) = result.unwrap(
        host.shared_send_stamped(mut set, 1u64, b"hello", b" world"),
    )
    if sent1 != 11u64 || seq1 != 10u32 { rc = 7 }

    // Wait on note channel for server RX stamp and client TX stamps (Sched | Software | Ack).
    let mut rx_total: u64 = 0
    let mut saw_sched = false
    let mut saw_sw = false
    let mut saw_ack = false
    let mut buf: Bytes = list.with_capacity(64)
    while rc == 77 && !(rx_total == 11u64 && saw_sched && saw_sw && saw_ack) {
        let mut progress = true
        while rc == 77 && progress {
            progress = false
            list.clear(mut buf)
            match host.shared_take_stamped(mut set, mut buf) {
                Ok((k, len, st_opt)) => {
                    progress = true
                    if k == 2u64 && len > 0u64 {
                        match st_opt {
                            Some(rx_st) => {
                                let dom_ok = match rx_st.domain {
                                    Software => true,
                                    Hardware => false,
                                }
                                let qual_ok = match rx_st.quality {
                                    Coalesced => true,
                                    _ => false,
                                }
                                if !dom_ok {
                                    rc = 8
                                } else if !qual_ok {
                                    rc = 9
                                } else if rx_st.ns == 0u64 {
                                    rc = 10
                                } else {
                                    rx_total = rx_total + len
                                }
                            },
                            None => { rc = 11 },
                        }
                    }
                },
                Error(TimedOut) => {},
                Error(_) => { rc = 12 },
            }
            if rc == 77 {
                match host.shared_tx_stamp(mut set) {
                    Ok(ts) => {
                        progress = true
                        if ts.key != 1u64 || ts.seq != seq1 || ts.ns == 0u64 {
                            rc = 13
                        } else {
                            let dom_ok = match ts.domain {
                                Software => true,
                                Hardware => false,
                            }
                            if !dom_ok {
                                rc = 14
                            } else {
                                match ts.stage {
                                    Sched => { saw_sched = true },
                                    Software => { saw_sw = true },
                                    Ack => { saw_ack = true },
                                    Hardware => { rc = 15 },
                                }
                            }
                        }
                    },
                    Error(TimedOut) => {},
                    Error(_) => { rc = 16 },
                }
            }
        }
        if rc == 77 && !(rx_total == 11u64 && saw_sched && saw_sw && saw_ack) {
            match channel.receive(rx_note) {
                Ok(note) => {
                    if note != 999u64 { rc = 18 }
                },
                Error(_) => { rc = 17 },
            }
        }
    }

    // Confirm socket is STILL healthy after EPOLLERR by sending a reply back from server (key 2) to client (key 1).
    if rc == 77 {
        let (sent2, seq2) = result.unwrap(
            host.shared_send_stamped(mut set, 2u64, b"ok", b""),
        )
        if sent2 != 2u64 || seq2 != 1u32 { rc = 19 }
        let mut got_client_rx = false
        while rc == 77 && !got_client_rx {
            list.clear(mut buf)
            match host.shared_take_stamped(mut set, mut buf) {
                Ok((k, len, st_opt)) => {
                    if k == 1u64 && len == 2u64 {
                        match st_opt {
                            Some(rx_st) => {
                                if rx_st.ns == 0u64 { rc = 20 } else { got_client_rx = true }
                            },
                            None => { rc = 24 },
                        }
                    }
                },
                Error(TimedOut) => {
                    match channel.receive(rx_note) {
                        Ok(_) => {},
                        Error(_) => { rc = 21 },
                    }
                },
                Error(_) => { rc = 22 },
            }
        }
    }
    if rc == 77 && host.shared_tx_stamps_dropped(set) != 0u64 { rc = 23 }

    let _ = take set
    let _ = take l
    rc
}
"#;
    let (program, names) = SourceProgram::lower(source, None);
    wf::module(&program).unwrap();
    let symbol = program
        .identity(program.functions[names["p3_stamps_native"].index()].instance)
        .symbol();
    for backend in [Backend::Cranelift, Backend::Llvm] {
        let engine = Engine {
            program: &program,
            backend,
        };
        let scratch = NativeArtifacts::new();
        fs::write(
            scratch.path().join("input.o"),
            engine.object(false, false, false),
        )
        .unwrap();
        let caller = format!(
            r#"
#include <stdint.h>
#include <stdio.h>
#include <assert.h>
#include "hirsel_core_rt.h"
{binding}
{sites}
typedef struct {{ uint64_t value; uint8_t status; }} WireResult;
extern WireResult {symbol}(HirselCoreContext *, uint64_t, uint64_t, uint64_t);
static uint8_t entry(HirselCoreContext *ctx, const HirselCoreProcessConfig *cfg, HirselCoreMainResult *out) {{
    (void)cfg; (void)out;
    WireResult r = {symbol}(ctx, 1, 2, 0);
    if (r.status != 0 || r.value != 77) {{
        fprintf(stderr, "p3_stamps_native failed: status=%d value=%llu\n", r.status, (unsigned long long)r.value);
        return 1;
    }}
    return 0;
}}
int main(void) {{ assert(hirsel_core_run(wire_config(), entry) == 0); return 0; }}
"#,
            binding = hirsel_core_program_tests::wire_socket::BINDINGS,
            sites = program.site_bindings(),
        );
        let executable = link_program(&scratch, &caller);
        let output = std::process::Command::new(executable).output().unwrap();
        assert!(
            output.status.success(),
            "backend={backend:?}\n{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

#[test]
fn p3_udp_stamps_native_cranelift_and_llvm() {
    let (program, names) =
        SourceProgram::lower(hirsel_core_program_tests::p3_udp_stamps::SOURCE, None);
    wf::module(&program).unwrap();
    let symbol = program
        .identity(program.functions[names["p3_udp_native"].index()].instance)
        .symbol();
    for backend in [Backend::Cranelift, Backend::Llvm] {
        let engine = Engine {
            program: &program,
            backend,
        };
        let scratch = NativeArtifacts::new();
        fs::write(
            scratch.path().join("input.o"),
            engine.object(false, false, false),
        )
        .unwrap();
        let caller = format!(
            r#"
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <assert.h>
#include "hirsel_core_rt.h"
#include "hirsel_core_rt_host.h"
static HirselCoreOsProcess *udp_process;
static void udp_free(void) {{ hirsel_core_os_process_free(udp_process); }}
static const HirselCoreProcessConfig *udp_config(void) {{
    if (!udp_process) {{
        HirselCoreNetRule rules[] = {{
            {{.dir=6,.family=0,.lo=0x7f000000,.bits=8,.first=0,.last=65535}},
            {{.dir=7,.family=0,.lo=0x7f000000,.bits=8,.first=0,.last=65535}}
        }};
        HirselCoreOsConfig cfg={{.root_limit=1048576,.grant_mask=6,.stdout_fd=1,.stderr_fd=2,.net_rules=rules,.net_rules_len=2,.target={{(const uint8_t*)"udp-s5",6}}}};
        HirselCoreOpenProcess p=hirsel_core_os_process_new(&cfg);
        assert(p.process); udp_process=p.process; atexit(udp_free);
    }}
    return hirsel_core_os_process_config(udp_process);
}}
{sites}
typedef struct {{ uint64_t value; uint8_t status; }} WireResult;
extern WireResult {symbol}(HirselCoreContext *, uint64_t, uint64_t, uint64_t);
static uint8_t entry(HirselCoreContext *ctx, const HirselCoreProcessConfig *cfg, HirselCoreMainResult *out) {{
    (void)cfg; (void)out;
    WireResult r = {symbol}(ctx, 1, 2, 0);
    if (r.status != 0 || r.value != 88) {{
        fprintf(stderr, "p3_udp_native failed: status=%d value=%llu\n", r.status, (unsigned long long)r.value);
        return 1;
    }}
    return 0;
}}
int main(void) {{ assert(hirsel_core_run(udp_config(), entry) == 0); return 0; }}
"#,
            sites = program.site_bindings(),
        );
        let executable = link_program(&scratch, &caller);
        let output = std::process::Command::new(executable).output().unwrap();
        assert!(
            output.status.success(),
            "backend={backend:?}\n{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

#[path = "support/spans.rs"]
mod spans;
include!("support/span_native.rs");
