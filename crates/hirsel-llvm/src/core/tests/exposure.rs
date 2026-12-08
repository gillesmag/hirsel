#[test]
fn exposed_helpers_keep_imported_carrier_facts() {
    let module = text::parse(include_str!(
        "../../../tests/core_runtime/carrier-shadow.core"
    ))
    .unwrap();
    wf::module(&module).unwrap();
    let facts = hirsel_core_ir::roles::Facts::new(&module);
    let mut caller = module.clone();
    caller.functions[1].body = None;
    assert_ne!(
        *expose::module(
            Cow::Borrowed(&caller),
            &hirsel_core_layout::compute(&caller.types).unwrap(),
            true
        ),
        caller
    );
    assert!(facts.place_blind(FuncId(1), 0));
    assert!(!hirsel_core_ir::roles::Facts::new(&caller).place_blind(FuncId(1), 0));
    let ir = carrier_ir(&caller, &facts, Target::X86_64Linux, false);
    assert!(ir.contains(SHADOW_START));
    let mut callee = module.clone();
    callee.functions[0].body = None;
    callee.functions[2].body = None;
    let callee = carrier_ir(&callee, &facts, Target::X86_64Linux, false);
    let object = hirsel_llvm_lazy::emit_program(
        &[
            hirsel_llvm_lazy::Unit::Text(&ir),
            hirsel_llvm_lazy::Unit::Text(&callee),
        ],
        &[symbol(&module, FuncId(2))],
    )
    .unwrap();
    let cases = [0, 1].map(|mode| Case {
        function: FuncId(2),
        args: vec![mode],
        limit: u64::MAX,
        injection: None,
    });
    let reports = execute_object(&module, &cases, "", "", Optimization::Speed, Some(object));
    for (case, report) in cases.iter().zip(reports) {
        assert_eq!(
            report.outcome,
            eval::run(&module, case.function, &case.args, case.limit).outcome
        );
        assert_eq!(report.used, 0);
    }
}

#[test]
fn exposure_bounds_a_branching_recursion_by_its_growth_not_the_budget() {
    // f0 recurses three times. Depth alone allows 3^7 copies, which the 2048
    // budget would cut off. The copies f0 makes inside its own copies share
    // one 450-instruction limit in the caller. The caller's terminal call
    // keeps its forwarding boundary, so one entry is exposed.
    let module = text::parse(
        "core v1
sig g0 = (u64) -> ()
inst n0 = tests@0/expose/fan [] []
inst n1 = tests@0/expose/entry [] []
fn f0 = n0 g0 {
b0(v0: u64):
 v1: u64 = const 0
 v2: bool = eq v0, v1
 branch v2, b1, b2
b1:
 return
b2:
 step
 v3: u64 = const 1
 v4: u64 = wrapping_sub v0, v3
 call f0 g0 (v4)
 call f0 g0 (v4)
 call f0 g0 (v4)
 return
}
fn f1 = n1 g0 {
b0(v0: u64):
 call f0 g0 (v0)
 call f0 g0 (v0)
 return
}
",
    )
    .unwrap();
    wf::module(&module).unwrap();
    let size = |m: &Module, f: usize| m.functions[f].body.as_ref().unwrap().insts.len();
    let exposed = expose::module(
        Cow::Borrowed(&module),
        &hirsel_core_layout::compute(&module.types).unwrap(),
        false,
    )
    .into_owned();
    let copies = (size(&exposed, 1) - size(&module, 1)) / size(&module, 0);
    assert!(
        copies > 1,
        "the entry copy and some recursive copies are exposed"
    );
    assert!(
        copies <= 1 + 450 / size(&module, 0),
        "{copies} copies of the recursion"
    );
}

#[test]
fn erased_slot_moves_keep_view_buffers_out_of_alias_scopes() {
    let source = r#"core v1
type t0 = own "List[u8]" { items: seq u8 }
sig g0 = (&view t0, &mut t0, u64) -> (u8)
inst n0 = core@1/m/move_slot [] []
fn f0 = n0 g0 {
  addr a0 = v0 byte v3 : ptr(storage seq u8)
  addr a1 = v1 byte v3 : ptr(storage seq u8)
  addr a2 = v4 index v3 : u8
  addr a3 = v5 index v3 : u8
b0(v0: ptr(place t0), v1: ptr(place t0), v2: u64):
  v3: u64 = const 0
  address a0
  address a1
  v4: ptr(storage seq u8) = read a0
  v5: ptr(storage seq u8) = read a1
  address a2
  address a3
  copy a2, a3, v2
  mark a2, v2, live : u8
  v6: u8 = read a2
  return v6
}
"#;
    let read = source
        .replace("  copy a2, a3, v2", "")
        .replace("  mark a2, v2, live : u8", "");
    let ordinary = text::parse(&read).unwrap();
    wf::module(&ordinary).unwrap();
    assert!(
        emit_ir_with_facts(&ordinary, false, true)
            .unwrap()
            .contains("ViewBuffers")
    );
    let module = text::parse(source).unwrap();
    wf::module(&module).unwrap();
    let stripped = wf::without_marks(Cow::Borrowed(&module));
    for module in [&module, stripped.as_ref()] {
        let ir = emit_ir_with_facts(module, false, true).unwrap();
        assert!(
            ir.contains("llvm.memmove") || ir.contains("llvm.memcpy"),
            "{ir}"
        );
        assert!(!ir.contains("ViewBuffers"), "{ir}");
    }
}
