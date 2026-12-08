use super::*;

#[test]
fn infallible_direct_calls_keep_the_external_and_indirect_failure_abi() {
    let module = text::parse(include_str!("../../../tests/core_runtime/infallible.core")).unwrap();
    let err = wf::module(&module).expect_err("unmetered mutual recursion must fail admission");
    assert!(err.contains("cycle without a metering charge"), "{err}");
    // This backend test exercises failure analysis on a recursive component with
    // no source of failure. An admitted recursive component would have a Step.
    assert_eq!(
        failure::Failures::new(&module).may_fail,
        [false, false, true, true, true]
    );
    let ir = emit_ir(&module).unwrap();
    assert!(ir.contains(&format!(
        "call i64 @{}.infallible",
        symbol(&module, FuncId(1))
    )));
    let mut unknown = module.clone();
    unknown.functions[1].body = None;
    assert!(failure::Failures::new(&unknown).may_fail.iter().all(|f| *f));
    let mut cases = vec![];
    for f in [0, 1, 4] {
        for n in [0, 5, 100] {
            cases.push((FuncId(f), vec![n]));
        }
    }
    for f in [2, 3] {
        for n in [0, 1, 63, 64, u64::MAX] {
            cases.push((FuncId(f), vec![7, n]));
        }
    }
    agree(&module, &cases);
}

#[test]
fn mechanical_drop_has_no_status_test_or_merge() {
    let module = text::parse(
        r#"core v1
type t0 = own "List" { items: seq u64 }
type t1 = own "Pair" { a: t0, b: t0 }
type t2 = resource "Finalized" drop f2 { items: seq u64 }
sig g0 = (&take t1, u64) -> (u64)
sig g1 = (&take t2, u64) -> (u64)
sig g2 = (ptr(node t2)) -> ()
inst n0 = test@0/status/drop_pair [] []
inst n1 = test@0/status/drop_finalized [] []
inst n2 = test@0/status/finalize [] []
fn f0 = n0 g0 {
  addr a0 = v0 : t1
b0(v0: ptr(place t1), v1: u64):
  address a0
  drop a0 t1
  return v1
}
fn f1 = n1 g1 {
  addr a0 = v0 : t2
b0(v0: ptr(place t2), v1: u64):
  address a0
  drop a0 t2
  return v1
}
fn f2 = n2 g2 {
b0(v0: ptr(node t2)):
  raise bounds
}
"#,
    )
    .unwrap();
    wf::module(&module).unwrap();
    let ir = emit_ir(&module).unwrap();
    verify_ir(&ir);
    let definition = |name: &str| {
        let reference = format!("@{name}(");
        ir.split("define ")
            .skip(1)
            .find(|body| body.lines().next().unwrap().contains(&reference))
            .and_then(|body| body.split_once("\n}"))
            .map(|(body, _)| body)
            .unwrap_or_else(|| panic!("missing definition {name}"))
    };
    let pair = definition("core_drop_1");
    let finalized = definition("core_resource_2");
    let body_for = |ty| {
        let call = format!("@core_drop_{ty}(");
        ir.split("define ")
            .skip(1)
            .filter_map(|body| body.split_once("\n}").map(|(body, _)| body))
            .find(|body| {
                body.lines()
                    .any(|line| line.contains("call ") && line.contains(&call))
            })
            .unwrap_or_else(|| panic!("missing drop caller for t{ty}\n{ir}"))
    };
    let caller = body_for(1);
    let status_branch = |body: &str| body.lines().any(|line| line.contains("icmp ne i8 "));
    let object = hirsel_llvm_lazy::emit_program_for_target(
        &[hirsel_llvm_lazy::Unit::Text(&ir)],
        &[symbol(&module, FuncId(0)), symbol(&module, FuncId(1))],
        Target::X86_64Linux,
    )
    .unwrap();
    let object = object::File::parse(&*object).unwrap();
    use object::{Object, ObjectSection, SectionKind};
    let text_bytes: u64 = object
        .sections()
        .filter(|section| section.kind() == SectionKind::Text)
        .map(|section| section.size())
        .sum();
    eprintln!("LLVM emitted text: {text_bytes} bytes");
    let control = body_for(2);
    for (name, body) in [
        ("pair", pair),
        ("finalized", finalized),
        ("caller", caller),
        ("control", control),
    ] {
        let blocks = body.lines().filter(|line| line.ends_with(':')).count();
        let branches = body.matches("br i1 ").count();
        eprintln!(
            "{name}: {blocks} blocks, {branches} conditional branches, {} IR bytes",
            body.len()
        );
    }
    assert!(finalized.contains("or i8 "), "{finalized}");
    assert!(status_branch(control), "{control}");
    assert!(pair.contains("@core_drop_0("), "{pair}");
    assert!(pair.contains("ret i8 0"), "{pair}");
    assert!(
        !pair.contains("or i8 ") && !pair.contains("alloca i8"),
        "{pair}"
    );
    assert!(!status_branch(caller), "{caller}");
}
