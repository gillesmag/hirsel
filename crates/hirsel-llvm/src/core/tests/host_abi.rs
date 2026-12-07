use super::*;

pub(super) fn parameters(op: HostOp) -> &'static [&'static str] {
    match op {
        HostOp::ExecSpawn => &["u64", "ptr", "ptr", "ptr", "ptr", "ptr", "u8", "u16", "u16"],
        HostOp::ExecWait => &["u64", "u8", "u64", "u64"],
        HostOp::ExecSignal => &["u64", "u8"],
        HostOp::ExecResize => &["u64", "u16", "u16"],
        HostOp::ExecNarrow => &["u64", "u32", "ptr", "ptr"],
        HostOp::Connect => &["u64", "u8", "u64", "u64", "u16", "u8", "u64", "u64"],
        HostOp::NetPermitsConnect => &["u64", "u8", "u64", "u64", "u16"],
        HostOp::Listen => &["u64", "u8", "u64", "u64", "u16", "u16"],
        HostOp::Accept => &["u64", "u8", "u64", "u64"],
        HostOp::LocalAddr | HostOp::PeerAddr | HostOp::NetNarrowBegin | HostOp::NetNarrowEnd => {
            &["u64"]
        }
        HostOp::NetDenials => &["u64", "ptr"],
        HostOp::RecvBounded => &["u64", "ptr", "u64", "u8", "u64", "u64"],
        HostOp::SendPair => &["u64", "ptr", "ptr", "u8", "u64", "u64"],
        HostOp::NetNarrow => &["u64", "u8", "u8", "u64", "u64", "u8", "u8", "u16", "u16"],
        HostOp::TlsConnect => &["u64", "u64", "ptr", "u8", "ptr", "ptr", "u8", "u64", "u64"],
        HostOp::TlsConnectPresenting => &[
            "u64", "u64", "ptr", "u8", "ptr", "ptr", "u64", "ptr", "u8", "u64", "u64",
        ],
        HostOp::TlsHello => &["u64", "u8", "u64", "u64"],
        HostOp::TlsAccept => &["u64", "ptr", "u64", "ptr", "u8", "u64", "u64"],
        HostOp::TlsAcceptVerified => {
            &["u64", "u64", "ptr", "u64", "ptr", "ptr", "u8", "u64", "u64"]
        }
        HostOp::TlsServerName | HostOp::TlsAlpnOffers | HostOp::TlsVerifiedName => &["u64"],
        HostOp::NetNarrowTls => &["u64", "ptr", "u16", "u16", "u8", "ptr"],
        HostOp::NetNarrowResolve => &["u64", "ptr"],
        HostOp::UnixConnect => &["u64", "ptr", "ptr", "u8", "u64", "u64"],
        HostOp::UnixListen => &["u64", "ptr", "ptr", "u16"],
        HostOp::UnixAccept | HostOp::RecvReady => &["u64", "u8", "u64", "u64"],
        HostOp::DatagramOpen => &["u64"],
        HostOp::DatagramBind => &["u64", "ptr", "ptr"],
        HostOp::DatagramConnect => &["u64", "ptr", "ptr"],
        HostOp::DatagramSend => &["u64", "ptr", "u8", "u64", "u64"],
        HostOp::DatagramSendTo => &["u64", "ptr", "ptr", "ptr", "u8", "u64", "u64"],
        HostOp::DatagramRecv => &["u64", "ptr", "u8", "u64", "u64"],
        HostOp::UdpOpen => &["u64", "bool", "u32", "u32", "u32", "u32"],
        HostOp::UdpBind => &["u64", "u8", "u64", "u64", "u16", "u32", "u32", "u32", "u32"],
        HostOp::UdpBindGroup => &[
            "u64", "u8", "u64", "u64", "u16", "u32", "u32", "u32", "u32", "u16", "u32", "ptr",
        ],
        HostOp::UdpRecv | HostOp::UdpSend => &["u64", "ptr", "ptr", "u8", "u64", "u64"],
        HostOp::UdpTryRecv => &["u64", "ptr", "ptr"],
        HostOp::UdpLocalAddr => &["u64"],
        HostOp::NetNarrowUnix => &["u64", "u8", "ptr", "ptr"],
        HostOp::AdmitModule | HostOp::CompilerCheckLibraryInput => &["u64", "u64", "ptr", "ptr"],
        HostOp::CompilerLibraryPipe => &["u64"],
        HostOp::CompileModule
        | HostOp::CompilerEvaluate
        | HostOp::CheckLibrary
        | HostOp::PlacesCall => &["u64", "ptr", "ptr"],
        HostOp::PlacesNarrow => &["u64", "ptr", "u64"],
        HostOp::SeedRead => &["u64", "u64", "ptr"],
        HostOp::CompilerReadSource => &["u64", "ptr", "ptr", "u64", "ptr"],
        HostOp::Resolve | HostOp::CredFetch => &["u64", "ptr", "ptr", "u8", "u64", "u64"],
        HostOp::SendSecret => &["u64", "ptr", "ptr", "ptr", "u8", "u64", "u64"],
        HostOp::ScramSha256 => &["u64", "u64", "ptr", "ptr", "ptr", "ptr", "u8", "u64", "u64"],
        HostOp::ScramFinalLen => &["u64", "ptr", "ptr"],
        HostOp::ScramVerify => &["u64", "ptr"],
        HostOp::SecretSeal => &["ptr", "ptr"],
        HostOp::SecretNarrow => &["u64", "ptr"],
        HostOp::SecretDeriveHmac | HostOp::SecretDeriveBase64 => &["u64", "ptr", "ptr", "ptr"],
        HostOp::SecretTicketKey => &["u64"],
        HostOp::SecretTicketSeal => &["u64", "u64", "ptr", "ptr", "ptr"],
        HostOp::SecretTicketOpen => &["u64", "ptr", "ptr", "ptr"],
        HostOp::Hse1Recipient => &["u64", "ptr"],
        HostOp::Hse1Open => &["u64", "ptr", "ptr"],
        HostOp::Hse1OpenChunk => &["u64", "u64", "ptr", "ptr"],
        HostOp::Hse1Seal => &["ptr", "ptr", "u64", "u64", "ptr"],
        HostOp::Hse1SealChunk => &["u64", "ptr"],
        HostOp::TlsAcceptWithTickets => &["u64", "ptr", "u64", "ptr", "ptr", "u8", "u64", "u64"],
        HostOp::SecretRedactor => &["u64"],
        HostOp::SecretRedactorAdd => &["u64", "u64"],
        HostOp::SecretRedact => &["u64", "ptr", "ptr"],
        HostOp::SecretDeriveDigest => &["u64", "u32", "ptr", "u32", "ptr", "ptr"],
        HostOp::TlsDerive => &["u64", "u64", "u64", "ptr", "ptr"],
        HostOp::SecretDeriveHkdf => &["u64", "ptr", "ptr", "u64", "ptr"],
        HostOp::SecretDeriveArgon2id => &["u64", "ptr", "u32", "u32", "u32", "u64", "ptr"],
        HostOp::NetSplit
        | HostOp::Stopped
        | HostOp::EnvLen
        | HostOp::ProvideRandom
        | HostOp::ClockIdle
        | HostOp::ClockIdleArmed
        | HostOp::ProcessTrigger => &["u64"],
        HostOp::ProvideProcess => &[],
        HostOp::ProvideRandomTape => &["ptr"],
        HostOp::ProvideDir | HostOp::ProvideNet | HostOp::ProvideExec | HostOp::PortNext => {
            &["u64"]
        }
        HostOp::ProvideStdout | HostOp::ProvideStderr => &["u64", "u64"],
        HostOp::StdinTerminal
        | HostOp::StdoutTerminal
        | HostOp::StderrTerminal
        | HostOp::StdoutSize
        | HostOp::StderrSize => &["u64"],
        HostOp::CallWord
        | HostOp::CallSecret
        | HostOp::NetJoin
        | HostOp::SharedRemove
        | HostOp::SharedRemoveWriter
        | HostOp::SharedForget => &["u64", "u64"],
        HostOp::SharedWatch => &["u64", "ptr", "u64"],
        HostOp::SharedReserve => &["u64", "ptr", "u64", "u64"],
        HostOp::SharedWritable => &["u64"],
        HostOp::SharedSend | HostOp::SharedCommit => &["u64", "u64", "ptr", "ptr"],
        HostOp::SharedReceive => &["ptr", "u64"],
        HostOp::SharedTake => &["u64", "ptr"],
        HostOp::CallPayload => &["u64", "u64", "ptr"],
        HostOp::CallPayloadPrefix => &["u64", "u64", "u64", "ptr"],
        HostOp::PortReply => &["u64"; 9],
        HostOp::PortFill | HostOp::UdpFillPackets => &["u64", "u64", "ptr"],
        HostOp::ProvideClock | HostOp::ClockAdvance | HostOp::ClockSetWall => &["u64", "u64"],
        HostOp::ClockAdvanceBoot => &["u64", "u64", "u64"],
        HostOp::StdinRead | HostOp::StdinSecret => &["u64", "ptr", "u8", "u64", "u64"],
        HostOp::EnvName => &["u64", "u64"],
        HostOp::Open => &["u64", "ptr", "u8"],
        HostOp::Close
        | HostOp::TryLock
        | HostOp::TryLockShared
        | HostOp::Unlock
        | HostOp::WallMs
        | HostOp::MonoNs
        | HostOp::BootNs => &["u64"],
        HostOp::Rename
        | HostOp::RenameDir
        | HostOp::SecretHmac
        | HostOp::SecretHmacSha1
        | HostOp::SecretVerifyHmacSha1
        | HostOp::SecretHmacSha384
        | HostOp::SecretHmacSha512
        | HostOp::SecretVerifyHmacSha384
        | HostOp::SecretVerifyHmacSha512
        | HostOp::SecretVerifyHmac => &["u64", "ptr", "ptr"],
        HostOp::ReadAt
        | HostOp::WriteAt
        | HostOp::SecretWrap
        | HostOp::SecretPublicKey
        | HostOp::SecretKeyShare => &["u64", "u64", "ptr"],
        HostOp::ZeroAt => &["u64", "u64", "u64"],
        HostOp::SecretJwsHmacSign | HostOp::SecretJwsHmacVerify => &["u64", "ptr", "ptr", "u64"],
        HostOp::SecretUnwrap => &["u64", "ptr", "ptr"],
        HostOp::SecretSign | HostOp::SecretSignTlsServerVerify => {
            &["u64", "u64", "u64", "ptr", "ptr"]
        }
        HostOp::SecretAgree => &["u64", "ptr", "ptr"],
        HostOp::SecretSignKey | HostOp::SecretSignKeyFromSeed => &["u64", "u64", "ptr", "ptr"],
        HostOp::ScheduleQuicInitial => &["u64", "ptr"],
        HostOp::ScheduleImportTraffic => &["u64"; 3],
        HostOp::TlsHandshakePsk => &["u64", "u64", "u64", "u64", "ptr", "ptr", "u64"],
        HostOp::TlsResumptionMaster => &["u64", "ptr"],
        HostOp::ScheduleTls13 => &["u64", "u64", "u64", "u64", "ptr", "ptr"],
        HostOp::ScheduleApplication => &["u64", "ptr"],
        HostOp::ScheduleKeyUpdate => &["u64", "bool"],
        HostOp::ScheduleRetire => &["u64", "u64"],
        HostOp::ScheduleFinished => &["u64", "u64", "ptr", "ptr"],
        HostOp::ScheduleVerifyFinished => &["u64", "u64", "ptr", "ptr"],
        HostOp::ScheduleDtls12 => &["u64", "u64", "u16", "u64", "ptr", "ptr", "ptr", "ptr"],
        HostOp::ScheduleImportSrtp => &["u64", "u64"],
        HostOp::ScheduleSrtp => &["u64", "u64"],
        HostOp::ScheduleSealer => &["u64", "u64", "u64", "u64"],
        HostOp::ScheduleSealerPair => &["u64"; 6],
        HostOp::ScheduleImportSframe | HostOp::ScheduleSframeRatchet => &["u64", "u64"],
        HostOp::ScheduleSframeOpener
        | HostOp::ScheduleSframeSendOverlaps
        | HostOp::SharedAdd
        | HostOp::SharedCredit
        | HostOp::SharedAddWriter => &["u64"; 3],
        HostOp::SharedAddCredit | HostOp::ScheduleSframeSealer => &["u64"; 4],
        HostOp::ScheduleNextOpener => &["u64"],
        HostOp::ScheduleOpener | HostOp::ScheduleSpaceInfo => &["u64", "u64"],
        HostOp::ScheduleHeaderMask => &["u64", "u64", "bool"],
        HostOp::PacketSeal => &["u64", "u64", "ptr", "u64", "u64", "ptr"],
        HostOp::PacketSealInto => &["u64", "u64", "ptr", "u64", "ptr", "u64", "ptr"],
        HostOp::PacketOpen => &["u64", "u64", "u64", "ptr", "u64", "u64", "ptr"],
        HostOp::PacketOpenInto => &["u64", "u64", "u64", "ptr", "u64", "u64", "ptr", "ptr"],
        HostOp::PacketMask => &["u64", "ptr", "u64", "ptr"],
        HostOp::SecretAeadSeal | HostOp::SecretAeadOpen => {
            &["u64", "u64", "u8", "ptr", "u64", "u64", "ptr", "ptr", "ptr"]
        }
        HostOp::SleepUntil | HostOp::SleepUntilWall | HostOp::WaitUntil => &["u64", "u64"],
        HostOp::Sync
        | HostOp::SyncDir
        | HostOp::ZeroExtension
        | HostOp::DirWindowsBacked
        | HostOp::StatFile => &["u64"],
        _ => &["u64", "ptr"],
    }
}

/// One function that calls provider row `op` and returns its results.
pub(super) fn provider_source(op: HostOp) -> String {
    let params = host_abi::parameters(op);
    let results: &[&str] = if matches!(op, HostOp::EnvGet | HostOp::EnvName) || op.tls_view() {
        &["ptr", "u8", "u32", "u64"]
    } else if matches!(op, HostOp::Random | HostOp::Stopped) {
        &[]
    } else if op.address_outcome() {
        &["u64", "u8", "u32", "u64", "u8", "u64", "u64", "u16"]
    } else if op.handshake_outcome() {
        &["u64", "u8", "u32", "u64", "u64", "u64", "u64", "u64"]
    } else if op == HostOp::ExecSpawn {
        &["u64", "u8", "u32", "u64", "u64", "u64", "u64"]
    } else if matches!(op, HostOp::Stat | HostOp::StatFile) {
        &["u64", "u8", "u32", "i64", "u8", "u64"]
    } else if !matches!(op, HostOp::WallMs | HostOp::MonoNs | HostOp::BootNs) {
        &["u64", "u8", "u32", "u64"]
    } else {
        &["u64"]
    };
    let names = |n: usize| {
        (0..n)
            .map(|i| format!("v{i}"))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let typed = |ts: &[&str], offset: usize| {
        ts.iter()
            .enumerate()
            .map(|(i, t)| format!("v{}: {t}", i + offset))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let outputs = typed(results, params.len());
    let returned = (params.len()..params.len() + results.len())
        .map(|i| format!("v{i}"))
        .collect::<Vec<_>>()
        .join(", ");
    let call = if results.is_empty() {
        format!("call rt.{} g0 ({})", op.name(), names(params.len()))
    } else {
        format!(
            "{} = call rt.{} g0 ({})",
            outputs,
            op.name(),
            names(params.len())
        )
    };
    let ret = if returned.is_empty() {
        "return".to_owned()
    } else {
        format!("return {returned}")
    };
    format!(
        "core v1\nsig g0 = ({}) -> ({})\ninst n0 = tests@0/provider/{} [] []\nfn f0 = n0 g0 {{\nb0({}):\n {}\n {}\n}}\n",
        params.join(", "),
        results.join(", "),
        op.name(),
        typed(params, 0),
        call,
        ret
    )
}

fn check_nested_frame_limit(target: Target) {
    let offset = memory_layout::CONTEXT_STACK_LIMIT.to_string();
    let ir = include_str!("../../../tests/core_runtime/nested-frame-limit.ll")
        .replace("STACK_LIMIT_OFFSET", &offset)
        .replace("CONTEXT_REGISTER", target.context_register());
    let object = hirsel_llvm_lazy::compile_ir_for_target(&ir, true, target).unwrap();
    let scratch = host_memory::NativeArtifacts::new();
    let dir = scratch.path();
    fs::write(dir.join("nested.o"), object).unwrap();
    fs::write(
        dir.join("nested.c"),
        r#"#include <stdint.h>
#include <stdio.h>
typedef struct { unsigned char prefix[STACK_LIMIT_OFFSET]; uintptr_t limit; } Context;
extern uint8_t nested_entry(Context *, Context *);
static Context outer, inner;
static Context *refused;
static uint64_t refusal_site;
uint8_t hirsel_core_stack_out(Context *ctx, uint64_t site) {
    refused = ctx;
    refusal_site = site;
    return 1;
}
int main(void) {
    inner.limit = UINTPTR_MAX;
    if (nested_entry(&outer, &inner) == 1 && refused == &inner && refusal_site == 2)
        return 0;
    puts("nested entry did not refuse against the tighter inner task");
    return 1;
}
"#
        .replace("STACK_LIMIT_OFFSET", &offset),
    )
    .unwrap();
    output(
        c_linker(target, false)
            .arg(dir.join("nested.c"))
            .arg(dir.join("nested.o"))
            .arg("-o")
            .arg(dir.join("nested")),
    );
    output(&mut c_executable(target, false, &dir.join("nested")));
}

/// The C-boundary poison law (`c_boundary_poison.rs`) under one seed.
fn check_c_boundary_poison(target: Target, seed: u64) {
    check_nested_frame_limit(target);
    let law = super::c_boundary_poison::law(seed);
    let module = text::parse(&law.core).unwrap_or_else(|e| panic!("{e:?}\n{}", law.core));
    wf::module(&module).unwrap_or_else(|e| panic!("{e:?}\n{}", law.core));
    let mut source = law.c.clone();
    for i in 0..module.functions.len() {
        source = source.replace(&format!("@F{i}@"), &symbol(&module, FuncId(i as u32)));
    }
    source.push_str(&module.site_bindings());
    for optimization in [Optimization::None, Optimization::Speed] {
        let scratch = host_memory::NativeArtifacts::new();
        let dir = scratch.path();
        std::fs::write(
            dir.join("core.o"),
            module.object(target, optimization, false),
        )
        .unwrap();
        std::fs::write(dir.join("test.c"), &source).unwrap();
        let mut compiler = c_linker(target, false);
        for symbol in super::c_boundary_poison::wraps(&source) {
            compiler.arg(format!("-Wl,--wrap={symbol}"));
        }
        output(
            link_runtime(
                compiler.arg(dir.join("test.c")).arg(dir.join("core.o")),
                target,
            )
            .arg("-o")
            .arg(dir.join("test")),
        );
        let run = c_executable(target, false, &dir.join("test"))
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&run.stdout);
        let failures = super::c_boundary_poison::failures(&law, &stdout);
        assert!(
            failures.is_empty(),
            "{target:?} seed {seed:#x} {optimization:?}: {} of {} cells failed ({:?})\n{}",
            failures.len(),
            law.cells,
            run.status,
            failures.join("\n")
        );
    }
}

/// Poisoned upper register and stack-slot bits must not change a value
/// crossing the C boundary in either direction (`c_boundary_poison.rs`).
#[test]
fn c_boundary_poison_bits() {
    check_c_boundary_poison(Target::X86_64Linux, 0x2496_c0de_5eed);
}

#[test]
#[ignore = "explicit AArch64 runtime integration target"]
fn aarch64_c_boundary_poison_bits() {
    check_c_boundary_poison(Target::Aarch64Linux, 0x2496_c0de_5eed);
}
