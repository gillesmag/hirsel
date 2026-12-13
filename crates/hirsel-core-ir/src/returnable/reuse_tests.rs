use super::*;

pub(in crate::returnable) fn apply_and_check(source: &str) -> Module {
    let mut module = crate::text::parse(source).unwrap();
    crate::wf::module(&module).unwrap_or_else(|e| panic!("input ill-formed: {e}"));
    let applied = crate::returnable::apply(&mut module);
    assert!(
        !applied.represented.is_empty(),
        "expected a represented returnable function: {applied:?}"
    );
    crate::wf::specialized_module(&module)
        .unwrap_or_else(|e| panic!("returnable rewrite ill-formed: {e}"));
    module
}

#[test]
fn returnable_reuses_demoted_carrier_and_index_across_dominated_loop_branch() {
    let source = r#"core v1
type t0 = own "List" { items: seq u64 }
type t1 = own "Msg" | Empty { } | Items { xs: t0 }
type t2 = own "Item" { v: u64 }
type t3 = own "Job" { code: fn g1, msg: t1, child: task }
sig g0 = (borrow view(token env), &take t3) -> () dest t2
sig g1 = (&view t1, borrow view(token task)) -> (u64)
sig g2 = (borrow view(token task), &mut t2) -> (u8, own(token causes))
sig g3 = (u64, &take t3, borrow view(fn g0), u64) -> (own(token task), u64)
sig g4 = (&take t1, own(token task)) -> ()
inst n0 = p@0/m/entry [] []
inst n1 = p@0/m/loop_wait [] []
inst n2 = p@0/m/spawn_it [] []
fn f0 = n0 g0 {
  addr a0 = v2 field 0 : ptr(fn g1)
  addr a1 = v2 field 1 : t1
  addr a2 = v2 field 2 : ptr(token task)
  addr a3 = v0 field 0 : u64
  addr a4 = v2 : t3
b0(v0: ptr(place t2), v1: ptr(token env), v2: ptr(place t3)):
  address a0
  address a1
  address a2
  address a3
  address a4
  v3: ptr(fn g1) = read a0
  v4: ptr(token task) = read a2
  v5: u64 = call v3 g1 (&a1, v4)
  store a3, v5
  drop a4 t3
  return
}
fn f1 = n1 g1 {
  slot s0 = u64
  slot s1 = t2
  addr a0 = v0 : t1
  addr a1 = a0 case 1 0 : t0
  addr a2 = v4 field 0 seq len : u64
  addr a3 = s0 : u64
  addr a4 = v4 field 0 seq len : u64
  addr a5 = v4 field 0 deref index v7 : u64
  addr a6 = s1 : t2
b0(v0: ptr(place t1), v1: ptr(token task)):
  address a0
  v2: u32 = case a0
  v3: u32 = const 1
  v14: bool = eq v2, v3
  branch v14, b1, b5
b1:
  address a1
  v4: ptr(place t0) = pointer a1
  live s0
  address a3
  v5: u64 = const 0
  store a3, v5
  address a2
  v6: u64 = read a2
  jump b2
b2:
  v7: u64 = read a3
  address a4
  v8: u64 = read a4
  v9: bool = lt v7, v8
  branch v9, b3, b4
b3:
  address a5
  v10: u64 = read a5
  live s1
  address a6
  v11: u8, v16: ptr(token causes) = call rt.join[t2] g2 (v1, &a6)
  dead s1
  v12: u64 = const 1
  v13: u64 = wrapping_add v7, v12
  store a3, v13
  jump b2
b4:
  dead s0
  return v6
b5:
  v15: u64 = const 0
  return v15
}
fn f2 = n2 g4 {
  slot s0 = t3
  addr a0 = s0 : t3
  addr a1 = a0 field 0 : ptr(fn g1)
  addr a2 = a0 field 1 : t1
  addr a3 = a0 field 2 : ptr(token task)
  addr a4 = v0 : t1
b0(v0: ptr(place t1), v1: ptr(token task)):
  live s0
  address a0
  address a1
  address a2
  address a3
  address a4
  v2: ptr(fn g1) = fnref f1
  store a1, v2
  copy a2, a4, whole move
  store a3, v1
  v3: u64 = const 4096
  v4: ptr(fn g0) = fnref f0
  v5: ptr(token task), v6: u64 = call rt.spawn[t3, t2] g3 (v3, &a0, v4, v3)
  v7: ptr(token task) = const 0x0
  v8: bool = eq v5, v7
  branch v8, b1, b2
b1:
  drop a0 t3
  dead s0
  return
b2:
  dead s0
  return
}
"#;
    apply_and_check(source);
}

#[test]
fn returnable_unifies_demoted_carrier_across_diamond_after_wait() {
    let source = r#"core v1
type t0 = own "List" { items: seq u64 }
type t1 = own "Msg" | Empty { } | Items { xs: t0 }
type t2 = own "Item" { v: u64 }
type t3 = own "Job" { code: fn g1, msg: t1, child: task, flag: bool }
sig g0 = (borrow view(token env), &take t3) -> () dest t2
sig g1 = (&view t1, borrow view(token task), bool) -> (u64)
sig g2 = (borrow view(token task), &mut t2) -> (u8, own(token causes))
sig g3 = (u64, &take t3, borrow view(fn g0), u64) -> (own(token task), u64)
sig g4 = (&take t1, own(token task), bool) -> ()
inst n0 = p@0/m/entry [] []
inst n1 = p@0/m/diamond_wait [] []
inst n2 = p@0/m/spawn_it [] []
fn f0 = n0 g0 {
  addr a0 = v2 field 0 : ptr(fn g1)
  addr a1 = v2 field 1 : t1
  addr a2 = v2 field 2 : ptr(token task)
  addr a3 = v2 field 3 : bool
  addr a4 = v0 field 0 : u64
  addr a5 = v2 : t3
b0(v0: ptr(place t2), v1: ptr(token env), v2: ptr(place t3)):
  address a0
  address a1
  address a2
  address a3
  address a4
  address a5
  v3: ptr(fn g1) = read a0
  v4: ptr(token task) = read a2
  v5: bool = read a3
  v6: u64 = call v3 g1 (&a1, v4, v5)
  store a4, v6
  drop a5 t3
  return
}
fn f1 = n1 g1 {
  slot s0 = t2
  addr a0 = v0 : t1
  addr a1 = a0 case 1 0 : t0
  addr a2 = s0 : t2
  addr a3 = v5 field 0 seq len : u64
  addr a4 = v5 field 0 seq len : u64
  addr a5 = v5 field 0 deref index v11 : u64
b0(v0: ptr(place t1), v1: ptr(token task), v2: bool):
  address a0
  v3: u32 = case a0
  v4: u32 = const 1
  v6: bool = eq v3, v4
  branch v6, b1, b5
b1:
  address a1
  v5: ptr(place t0) = pointer a1
  live s0
  address a2
  v7: u8, v8: ptr(token causes) = call rt.join[t2] g2 (v1, &a2)
  dead s0
  branch v2, b2, b3
b2:
  v9: u64 = const 0
  address a3
  v10: u64 = read a3
  v12: bool = lt v9, v10
  branch v12, b4(v9, v10), b5
b3:
  v13: u64 = const 0
  address a4
  v14: u64 = read a4
  v15: bool = lt v13, v14
  branch v15, b4(v13, v14), b5
b4(v11: u64, v18: u64):
  address a5
  v16: u64 = read a5
  return v16
b5:
  v17: u64 = const 0
  return v17
}
fn f2 = n2 g4 {
  slot s0 = t3
  addr a0 = s0 : t3
  addr a1 = a0 field 0 : ptr(fn g1)
  addr a2 = a0 field 1 : t1
  addr a3 = a0 field 2 : ptr(token task)
  addr a4 = a0 field 3 : bool
  addr a5 = v0 : t1
b0(v0: ptr(place t1), v1: ptr(token task), v2: bool):
  live s0
  address a0
  address a1
  address a2
  address a3
  address a4
  address a5
  v3: ptr(fn g1) = fnref f1
  store a1, v3
  copy a2, a5, whole move
  store a3, v1
  store a4, v2
  v4: u64 = const 4096
  v5: ptr(fn g0) = fnref f0
  v6: ptr(token task), v7: u64 = call rt.spawn[t3, t2] g3 (v4, &a0, v5, v4)
  v8: ptr(token task) = const 0x0
  v9: bool = eq v6, v8
  branch v9, b1, b2
b1:
  drop a0 t3
  dead s0
  return
b2:
  dead s0
  return
}
"#;
    apply_and_check(source);
}

#[test]
fn returnable_respects_loop_param_redef_and_park_reload_boundaries() {
    let source = r#"core v1
type t0 = own "List" { items: seq u64 }
type t1 = own "Msg" | Empty { } | Items { xs: t0 }
type t2 = own "Item" { v: u64 }
type t3 = own "Job" { code: fn g1, msg: t1, child: task }
sig g0 = (borrow view(token env), &take t3) -> () dest t2
sig g1 = (&view t1, borrow view(token task)) -> (u64)
sig g2 = (borrow view(token task), &mut t2) -> (u8, own(token causes))
sig g3 = (u64, &take t3, borrow view(fn g0), u64) -> (own(token task), u64)
sig g4 = (&take t1, own(token task)) -> ()
inst n0 = p@0/m/entry [] []
inst n1 = p@0/m/param_loop [] []
inst n2 = p@0/m/spawn_it [] []
fn f0 = n0 g0 {
  addr a0 = v2 field 0 : ptr(fn g1)
  addr a1 = v2 field 1 : t1
  addr a2 = v2 field 2 : ptr(token task)
  addr a3 = v0 field 0 : u64
  addr a4 = v2 : t3
b0(v0: ptr(place t2), v1: ptr(token env), v2: ptr(place t3)):
  address a0
  address a1
  address a2
  address a3
  address a4
  v3: ptr(fn g1) = read a0
  v4: ptr(token task) = read a2
  v5: u64 = call v3 g1 (&a1, v4)
  store a3, v5
  drop a4 t3
  return
}
fn f1 = n1 g1 {
  slot s0 = t2
  addr a0 = v0 : t1
  addr a1 = a0 case 1 0 : t0
  addr a2 = v4 field 0 seq len : u64
  addr a3 = v4 field 0 deref index v6 : u64
  addr a4 = s0 : t2
b0(v0: ptr(place t1), v1: ptr(token task)):
  address a0
  v2: u32 = case a0
  v3: u32 = const 1
  v14: bool = eq v2, v3
  branch v14, b1, b5
b1:
  address a1
  v4: ptr(place t0) = pointer a1
  v5: u64 = const 0
  jump b2(v5)
b2(v6: u64):
  address a2
  v7: u64 = read a2
  v8: bool = lt v6, v7
  branch v8, b3, b4
b3:
  address a3
  v9: u64 = read a3
  live s0
  address a4
  v10: u8, v11: ptr(token causes) = call rt.join[t2] g2 (v1, &a4)
  dead s0
  v12: u64 = const 1
  v13: u64 = wrapping_add v6, v12
  jump b2(v13)
b4:
  return v6
b5:
  v15: u64 = const 0
  return v15
}
fn f2 = n2 g4 {
  slot s0 = t3
  addr a0 = s0 : t3
  addr a1 = a0 field 0 : ptr(fn g1)
  addr a2 = a0 field 1 : t1
  addr a3 = a0 field 2 : ptr(token task)
  addr a4 = v0 : t1
b0(v0: ptr(place t1), v1: ptr(token task)):
  live s0
  address a0
  address a1
  address a2
  address a3
  address a4
  v2: ptr(fn g1) = fnref f1
  store a1, v2
  copy a2, a4, whole move
  store a3, v1
  v3: u64 = const 4096
  v4: ptr(fn g0) = fnref f0
  v5: ptr(token task), v6: u64 = call rt.spawn[t3, t2] g3 (v3, &a0, v4, v3)
  v7: ptr(token task) = const 0x0
  v8: bool = eq v5, v7
  branch v8, b1, b2
b1:
  drop a0 t3
  dead s0
  return
b2:
  dead s0
  return
}
"#;
    apply_and_check(source);
}

#[test]
fn drop_flag_shadowed_across_wait_preserves_promoted_variant_cleanup() {
    let source = r#"core v1
type t0 = own "List" { items: seq u64 }
type t1 = own "Result" | Ok { v: t0 } | Err { e: u64 }
type t2 = own "Job" { code: fn g1, a: task, b: task, cond: bool }
sig g0 = (borrow view(token env), &take t2) -> () dest t1
sig g1 = (borrow view(token task), borrow view(token task), bool) -> (u64)
sig g2 = (borrow view(token task), &mut t1) -> (u8, own(token causes))
sig g3 = (u64, &take t2, borrow view(fn g0), u64) -> (own(token task), u64)
sig g4 = (own(token task), own(token task), bool) -> ()
inst n0 = p@0/m/entry [] []
inst n1 = p@0/m/worker [] []
inst n2 = p@0/m/spawn_it [] []
fn f0 = n0 g0 {
  addr a0 = v2 field 0 : ptr(fn g1)
  addr a1 = v2 field 1 : ptr(token task)
  addr a2 = v2 field 2 : ptr(token task)
  addr a3 = v2 field 3 : bool
  addr a4 = v0 case 1 0 : u64
  addr a5 = v0 : t1
  addr a6 = v2 : t2
b0(v0: ptr(place t1), v1: ptr(token env), v2: ptr(place t2)):
  address a0
  v3: ptr(fn g1) = read a0
  address a1
  v4: ptr(token task) = read a1
  address a2
  v5: ptr(token task) = read a2
  address a3
  v6: bool = read a3
  v7: u64 = call v3 g1 (v4, v5, v6)
  address a5
  set_case a5, 1
  address a4
  store a4, v7
  address a6
  drop a6 t2
  return
}
fn f1 = n1 g1 {
  slot s0 = t1
  slot s1 = bool
  slot s2 = t1
  addr a0 = s0 : t1
  addr a1 = s1 : bool
  addr a2 = v3 : t1
  addr a3 = s2 : t1
b0(v0: ptr(token task), v1: ptr(token task), v2: bool):
  live s0
  address a0
  v3: ptr(place t1) = pointer a0
  v4: u8, v5: ptr(token causes) = call rt.join[t1] g2 (v0, &a0)
  live s1
  address a1
  v6: bool = const true
  store a1, v6
  branch v2, b1, b2
b1:
  jump b3
b2:
  address a2
  drop a2 t1
  v7: bool = const false
  store a1, v7
  jump b3
b3:
  live s2
  address a3
  v8: u8, v9: ptr(token causes) = call rt.join[t1] g2 (v1, &a3) fail b5
  drop a3 t1
  dead s2
  v10: bool = read a1
  branch v10, b4, b6
b4:
  address a2
  drop a2 t1
  jump b6
b5:
  dead s2
  v11: bool = read a1
  branch v11, b7, b8
b6:
  dead s1
  dead s0
  v12: u64 = const 0
  return v12
b7:
  address a2
  drop a2 t1
  jump b8
b8:
  dead s1
  dead s0
  propagate
}
fn f2 = n2 g4 {
  slot s0 = t2
  addr a0 = s0 : t2
  addr a1 = a0 field 0 : ptr(fn g1)
  addr a2 = a0 field 1 : ptr(token task)
  addr a3 = a0 field 2 : ptr(token task)
  addr a4 = a0 field 3 : bool
b0(v0: ptr(token task), v1: ptr(token task), v2: bool):
  live s0
  address a0
  address a1
  address a2
  address a3
  address a4
  v3: ptr(fn g1) = fnref f1
  store a1, v3
  store a2, v0
  store a3, v1
  store a4, v2
  v4: u64 = const 4096
  v5: ptr(fn g0) = fnref f0
  v6: ptr(token task), v7: u64 = call rt.spawn[t2, t1] g3 (v4, &a0, v5, v4)
  v8: ptr(token task) = const 0x0
  v9: bool = eq v6, v8
  branch v9, b1, b2
b1:
  drop a0 t2
  dead s0
  return
b2:
  dead s0
  return
}
"#;
    apply_and_check(source);
}

#[test]
fn demoted_parameter_pointer_spill_at_park_does_not_borrow_escape() {
    let source = r#"core v1
type t0 = own "List" { items: seq u64 }
type t1 = own "Msg" | Empty { } | Items { xs: t0 }
type t2 = own "Item" { v: u64 }
type t3 = own "Job" { code: fn g1, msg: t1, child: task }
sig g0 = (borrow view(token env), &take t3) -> () dest t2
sig g1 = (&view t1, borrow view(token task)) -> (u64)
sig g2 = (borrow view(token task), &mut t2) -> (u8, own(token causes))
sig g3 = (u64, &take t3, borrow view(fn g0), u64) -> (own(token task), u64)
sig g4 = (&take t1, own(token task)) -> ()
inst n0 = p@0/m/entry [] []
inst n1 = p@0/m/park_ptr [] []
inst n2 = p@0/m/spawn_it [] []
fn f0 = n0 g0 {
  addr a0 = v2 field 0 : ptr(fn g1)
  addr a1 = v2 field 1 : t1
  addr a2 = v2 field 2 : ptr(token task)
  addr a3 = v0 field 0 : u64
  addr a4 = v2 : t3
b0(v0: ptr(place t2), v1: ptr(token env), v2: ptr(place t3)):
  address a0
  address a1
  address a2
  address a3
  address a4
  v3: ptr(fn g1) = read a0
  v4: ptr(token task) = read a2
  v5: u64 = call v3 g1 (&a1, v4)
  store a3, v5
  drop a4 t3
  return
}
fn f1 = n1 g1 {
  slot s0 = t2
  addr a0 = v0 : t1
  addr a1 = a0 case 1 0 : t0
  addr a2 = v4 field 0 seq len : u64
  addr a3 = s0 : t2
b0(v0: ptr(place t1), v1: ptr(token task)):
  address a0
  v2: u32 = case a0
  v3: u32 = const 1
  v9: bool = eq v2, v3
  branch v9, b1, b2
b1:
  address a1
  v4: ptr(place t0) = pointer a1
  live s0
  address a3
  v5: u8, v6: ptr(token causes) = call rt.join[t2] g2 (v1, &a3)
  dead s0
  address a2
  v7: u64 = read a2
  return v7
b2:
  v8: u64 = const 0
  return v8
}
fn f2 = n2 g4 {
  slot s0 = t3
  addr a0 = s0 : t3
  addr a1 = a0 field 0 : ptr(fn g1)
  addr a2 = a0 field 1 : t1
  addr a3 = a0 field 2 : ptr(token task)
  addr a4 = v0 : t1
b0(v0: ptr(place t1), v1: ptr(token task)):
  live s0
  address a0
  address a1
  address a2
  address a3
  address a4
  v2: ptr(fn g1) = fnref f1
  store a1, v2
  copy a2, a4, whole move
  store a3, v1
  v3: u64 = const 4096
  v4: ptr(fn g0) = fnref f0
  v5: ptr(token task), v6: u64 = call rt.spawn[t3, t2] g3 (v3, &a0, v4, v3)
  v7: ptr(token task) = const 0x0
  v8: bool = eq v5, v7
  branch v8, b1, b2
b1:
  drop a0 t3
  dead s0
  return
b2:
  dead s0
  return
}
"#;
    apply_and_check(source);
}

#[test]
fn homed_loop_composite_reinitialized_field_by_field_refuses_cleanly() {
    let source = r#"core v1
type t0 = own "Pair" { a: u64, b: u64 }
type t1 = own "Reply" { v: u64 }
sig g0 = (borrow view(token task), bool) -> (u64)
sig g1 = (borrow view(token task), &mut t1) -> (u8, own(token causes))
inst n0 = p@0/m/loop_pair [] []
fn f0 = n0 g0 {
  slot s0 = t0
  slot s1 = t1
  addr a0 = s0 : t0
  addr a1 = a0 field 0 : u64
  addr a2 = a0 field 1 : u64
  addr a3 = s1 : t1
b0(v0: ptr(token task), v1: bool):
  jump b1
b1:
  live s0
  address a0
  address a1
  address a2
  v2: u64 = const 1
  store a1, v2
  store a2, v2
  live s1
  address a3
  v3: u8, v4: ptr(token causes) = call rt.join[t1] g1 (v0, &a3)
  dead s1
  drop a0 t0
  dead s0
  branch v1, b1, b2
b2:
  v5: u64 = const 0
  return v5
}
"#;
    let module = crate::text::parse(source).unwrap();
    crate::wf::module(&module).unwrap();
    let recipes = hirsel_core_layout::compute(&module.types).unwrap();
    let body = module.functions[0].body.as_ref().unwrap();
    let no = [false];
    let transfers = BTreeSet::new();
    let calling = sites::Calling {
        ok: &no,
        owned: &no,
        transfers: &transfers,
    };
    let waits = sites::sites_of(body, calling, true);
    let plan = shape::shape(
        &module,
        &recipes,
        body,
        &module.signatures[0],
        waits,
        &BTreeMap::new(),
    );
    assert_eq!(plan.err(), Some(Refusal::LiveAddress));
}

#[test]
fn homed_receive_loop_moving_its_message_out_refuses_cleanly() {
    let source = |back: &str| {
        format!(
            r#"core v1
type t0 = own "Msg" {{ a: u64, b: u64 }}
sig g0 = (borrow view(token receiver), bool) -> ()
sig g1 = (borrow view(token receiver), &mut t0) -> (bool)
inst n0 = p@0/m/drain [] []
fn f0 = n0 g0 {{
  slot s0 = t0
  slot s1 = t0
  addr a0 = s0 : t0
  addr a1 = s1 : t0
b0(v0: ptr(token receiver), v1: bool):
  jump b1
b1:
  live s0
  address a0
  v2: bool = call rt.receive[t0] g1 (v0, &a0)
  live s1
  address a1
  copy a1, a0, whole move
  drop a1 t0
  dead s1
  dead s0
  branch v1, {back}, b2
b2:
  return
}}
"#
        )
    };
    let shape_of = |back: &str| {
        let module = crate::text::parse(&source(back)).unwrap();
        crate::wf::module(&module).unwrap();
        let recipes = hirsel_core_layout::compute(&module.types).unwrap();
        let body = module.functions[0].body.as_ref().unwrap();
        let no = [false];
        let transfers = BTreeSet::new();
        let calling = sites::Calling {
            ok: &no,
            owned: &no,
            transfers: &transfers,
        };
        let waits = sites::sites_of(body, calling, true);
        shape::shape(
            &module,
            &recipes,
            body,
            &module.signatures[0],
            waits,
            &BTreeMap::new(),
        )
        .err()
    };
    assert_eq!(shape_of("b2"), None);
    assert_eq!(shape_of("b1"), Some(Refusal::LiveAddress));
}

#[test]
fn loop_composite_sent_on_channel_stays_local_in_returnable_variant() {
    let source = r#"core v1
type t0 = own "Pair" { a: u64, b: u64 }
type t1 = own "Reply" { v: u64 }
type t2 = own "Job" { code: fn g1, tx: sender, child: task, cond: bool }
sig g0 = (borrow view(token env), &take t2) -> () dest t1
sig g1 = (borrow view(token sender), borrow view(token task), bool) -> (u64)
sig g2 = (borrow view(token task), &mut t1) -> (u8, own(token causes))
sig g3 = (borrow view(token sender), &take t0) -> (bool)
sig g4 = (u64, &take t2, borrow view(fn g0), u64) -> (own(token task), u64)
sig g5 = (own(token sender), own(token task), bool) -> ()
inst n0 = p@0/m/entry [] []
inst n1 = p@0/m/send_loop [] []
inst n2 = p@0/m/spawn_it [] []
fn f0 = n0 g0 {
  addr a0 = v2 field 0 : ptr(fn g1)
  addr a1 = v2 field 1 : ptr(token sender)
  addr a2 = v2 field 2 : ptr(token task)
  addr a3 = v2 field 3 : bool
  addr a4 = v0 field 0 : u64
  addr a5 = v2 : t2
b0(v0: ptr(place t1), v1: ptr(token env), v2: ptr(place t2)):
  address a0
  address a1
  address a2
  address a3
  address a4
  address a5
  v3: ptr(fn g1) = read a0
  v4: ptr(token sender) = read a1
  v5: ptr(token task) = read a2
  v6: bool = read a3
  v7: u64 = call v3 g1 (v4, v5, v6)
  store a4, v7
  drop a5 t2
  return
}
fn f1 = n1 g1 {
  slot s0 = t0
  slot s1 = t1
  addr a0 = s0 : t0
  addr a1 = a0 field 0 : u64
  addr a2 = a0 field 1 : u64
  addr a3 = s1 : t1
b0(v0: ptr(token sender), v1: ptr(token task), v2: bool):
  jump b1
b1:
  live s1
  address a3
  v3: u8, v4: ptr(token causes) = call rt.join[t1] g2 (v1, &a3)
  dead s1
  live s0
  address a0
  address a1
  address a2
  v5: u64 = const 7
  store a1, v5
  store a2, v5
  v6: bool = call rt.send[t0] g3 (v0, &a0)
  drop a0 t0
  dead s0
  branch v2, b1, b2
b2:
  v7: u64 = const 0
  return v7
}
fn f2 = n2 g5 {
  slot s0 = t2
  addr a0 = s0 : t2
  addr a1 = a0 field 0 : ptr(fn g1)
  addr a2 = a0 field 1 : ptr(token sender)
  addr a3 = a0 field 2 : ptr(token task)
  addr a4 = a0 field 3 : bool
b0(v0: ptr(token sender), v1: ptr(token task), v2: bool):
  live s0
  address a0
  address a1
  address a2
  address a3
  address a4
  v3: ptr(fn g1) = fnref f1
  store a1, v3
  store a2, v0
  store a3, v1
  store a4, v2
  v4: u64 = const 4096
  v5: ptr(fn g0) = fnref f0
  v6: ptr(token task), v7: u64 = call rt.spawn[t2, t1] g4 (v4, &a0, v5, v4)
  v8: ptr(token task) = const 0x0
  v9: bool = eq v6, v8
  branch v9, b1, b2
b1:
  drop a0 t2
  dead s0
  return
b2:
  dead s0
  return
}
"#;
    apply_and_check(source);
}

#[test]
fn a_slot_pointer_no_resume_reads_is_taken_where_the_body_takes_it() {
    let source = r#"core v1
type t0 = own "List" { items: seq u64 }
type t1 = own "Msg" | Empty { } | Items { xs: t0 }
type t2 = own "Item" { v: u64 }
type t3 = own "Job" { code: fn g1, msg: t1, child: task }
sig g0 = (borrow view(token env), &take t3) -> () dest t2
sig g1 = (&view t1, borrow view(token task)) -> (u64)
sig g2 = (borrow view(token task), &mut t2) -> (u8, own(token causes))
sig g3 = (u64, &take t3, borrow view(fn g0), u64) -> (own(token task), u64)
sig g4 = (&take t1, own(token task)) -> ()
inst n0 = p@0/m/entry [] []
inst n1 = p@0/m/slot_loop [] []
inst n2 = p@0/m/spawn_it [] []
fn f0 = n0 g0 {
  addr a0 = v2 field 0 : ptr(fn g1)
  addr a1 = v2 field 1 : t1
  addr a2 = v2 field 2 : ptr(token task)
  addr a3 = v0 field 0 : u64
  addr a4 = v2 : t3
b0(v0: ptr(place t2), v1: ptr(token env), v2: ptr(place t3)):
  address a0
  address a1
  address a2
  address a3
  address a4
  v3: ptr(fn g1) = read a0
  v4: ptr(token task) = read a2
  v5: u64 = call v3 g1 (&a1, v4)
  store a3, v5
  drop a4 t3
  return
}
fn f1 = n1 g1 {
  slot s0 = t2
  slot s1 = t2
  addr a0 = s0 : t2
  addr a1 = s1 : t2
  addr a2 = a1 field 0 : u64
  addr a3 = v4 field 0 : u64
b0(v0: ptr(place t1), v1: ptr(token task)):
  v2: u64 = const 0
  jump b1(v2)
b1(v3: u64):
  v5: u64 = const 2
  v6: bool = lt v3, v5
  branch v6, b2, b3
b2:
  live s1
  address a1
  address a2
  store a2, v3
  v4: ptr(place t2) = pointer a1
  address a3
  v7: u64 = read a3
  drop a1 t2
  dead s1
  v8: u64 = const 1
  v9: u64 = wrapping_add v3, v8
  jump b1(v9)
b3:
  live s0
  address a0
  v10: u8, v11: ptr(token causes) = call rt.join[t2] g2 (v1, &a0)
  dead s0
  return v3
}
fn f2 = n2 g4 {
  slot s0 = t3
  addr a0 = s0 : t3
  addr a1 = a0 field 0 : ptr(fn g1)
  addr a2 = a0 field 1 : t1
  addr a3 = a0 field 2 : ptr(token task)
  addr a4 = v0 : t1
b0(v0: ptr(place t1), v1: ptr(token task)):
  live s0
  address a0
  address a1
  address a2
  address a3
  address a4
  v2: ptr(fn g1) = fnref f1
  store a1, v2
  copy a2, a4, whole move
  store a3, v1
  v3: u64 = const 4096
  v4: ptr(fn g0) = fnref f0
  v5: ptr(token task), v6: u64 = call rt.spawn[t3, t2] g3 (v3, &a0, v4, v3)
  v7: ptr(token task) = const 0x0
  v8: bool = eq v5, v7
  branch v8, b1, b2
b1:
  drop a0 t3
  dead s0
  return
b2:
  dead s0
  return
}
"#;
    apply_and_check(source);
}
