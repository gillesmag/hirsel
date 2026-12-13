use super::*;

pub(super) fn provider_source(op: HostOp) -> String {
    use hirsel_core_ir::{PlaceTy, RtOp, RtPtr, RtTy, Ty, text};
    let sig = RtOp::Host(op).descriptor();
    let ty = |t: RtTy| -> String {
        match t {
            RtTy::Scalar(s) => s.name().to_owned(),
            RtTy::Vector(v) => format!("v{}x{}", v.lanes(), v.lane().name()),
            RtTy::Ptr(RtPtr::Token(k)) => format!("ptr(token {})", text::token_kind(k)),
            RtTy::Ptr(RtPtr::ConnHandle) => "ptr(token client)".to_owned(),
            RtTy::Ptr(RtPtr::ByteCarrier | RtPtr::CarrierOfPlain | RtPtr::ExecRuleArgument) => {
                "ptr(place t0)".to_owned()
            }
            RtTy::Ptr(RtPtr::PlainMut(_)) => "ptr(place t1)".to_owned(),
            RtTy::Ptr(RtPtr::CarrierOfByteCarriers) => "ptr(place t2)".to_owned(),
            RtTy::Ptr(RtPtr::CarrierOfSecrets) => "ptr(place t3)".to_owned(),
            RtTy::Ptr(RtPtr::CarrierOfSockets) => "ptr(place t5)".to_owned(),
            RtTy::Ptr(RtPtr::ByteStorage | RtPtr::PlainReadBytes) => {
                "ptr(storage seq u8)".to_owned()
            }
            RtTy::Ptr(RtPtr::StaticBytes) => "ptr(static d0)".to_owned(),
            RtTy::Ptr(RtPtr::Place(PlaceTy::Value(Ty::Scalar(s)))) => {
                format!("ptr(place {})", s.name())
            }
            RtTy::Ptr(RtPtr::Place(PlaceTy::Declared(t))) => format!("ptr(place t{})", t.0),
            RtTy::Ptr(RtPtr::FlowRecord) => "ptr(place t4)".to_owned(),
            other => unreachable!("unexpected host rt ty for {}: {other:?}", op.name()),
        }
    };
    let params = sig
        .params
        .iter()
        .map(|p| ty(p.value().expect("a host op takes word params")))
        .collect::<Vec<_>>();
    let plain = sig
        .params
        .iter()
        .filter_map(|p| match p.value() {
            Some(RtTy::Ptr(RtPtr::PlainMut(bytes))) => Some(bytes),
            _ => None,
        })
        .fold(64, u64::max);
    let results = sig.results.iter().map(|&t| ty(t)).collect::<Vec<_>>();
    let modes = sig
        .params
        .iter()
        .zip(&params)
        .map(|(p, word)| match p {
            hirsel_core_ir::RtParam::Borrow { loan, .. } => {
                let loan = match loan {
                    hirsel_core_ir::Loan::Mut => "mut",
                    _ => "view",
                };
                format!("borrow {loan}{}", &word["ptr".len()..])
            }
            hirsel_core_ir::RtParam::Own(_) => format!("own{}", &word["ptr".len()..]),
            _ => word.clone(),
        })
        .collect::<Vec<_>>();
    let owned = results
        .iter()
        .map(|word| match word.strip_prefix("ptr") {
            Some(pointee) => format!("own{pointee}"),
            None => word.clone(),
        })
        .collect::<Vec<_>>();
    let names = |n: usize| {
        (0..n)
            .map(|i| format!("v{i}"))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let typed = |ts: &[String], offset: usize| {
        ts.iter()
            .enumerate()
            .map(|(i, t)| format!("v{}: {t}", i + offset))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let outputs = typed(&results, params.len());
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
        "core v1\ntype t0 = own \"Bytes\" {{ data: seq u8 }}\ntype t1 = own \"Buf\" {{ data: array {} u8 }}\ntype t2 = own \"BytesList\" {{ items: seq t0 }}\ntype t3 = own \"Secrets\" {{ items: seq secret }}\ntype t4 = scoped \"Flow\" {{ x: u64 }}\ntype t5 = own \"Sockets\" {{ items: seq socket }}\nstatic d0 = align 1 hex 00\nsig g0 = ({}) -> ({})\ninst n0 = tests@0/provider/{} [] []\nfn f0 = n0 g0 {{\nb0({}):\n {}\n {}\n}}\n",
        plain,
        modes.join(", "),
        owned.join(", "),
        op.name(),
        typed(&params, 0),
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

#[test]
fn c_boundary_poison_bits() {
    check_c_boundary_poison(Target::X86_64Linux, 0x2496_c0de_5eed);
}

#[test]
#[ignore = "explicit AArch64 runtime integration target"]
fn aarch64_c_boundary_poison_bits() {
    check_c_boundary_poison(Target::Aarch64Linux, 0x2496_c0de_5eed);
}
