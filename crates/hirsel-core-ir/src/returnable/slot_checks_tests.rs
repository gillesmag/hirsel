use super::super::reuse::tests::apply_and_check;

#[test]
fn a_scalar_slot_live_across_a_wait_keeps_the_bounds_its_reads_prove() {
    check_worker(
        r#"type t0 = own "List" { items: seq u64 }
type t1 = own "Msg" | Empty { } | Items { xs: t0 }"#,
        r#"type t4 = scoped "Span" { items: seq u64 }"#,
        r#"fn f1 = n1 g1 {
  slot s0 = u64
  slot s1 = t2
  slot s2 = t4
  addr a0 = v0 : t1
  addr a1 = a0 case 1 0 : t0
  addr a2 = v4 field 0 seq len : u64
  addr a3 = s0 : u64
  addr a4 = v4 field 0 seq len : u64
  addr a5 = v4 field 0 deref index v7 : u64
  addr a6 = s1 : t2
  addr a7 = s2 : t4
  addr a8 = v4 : t0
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
  v17: u64 = read a3
  live s2
  address a8
  address a7
  carrier a7 slice a8, v17, v8
  dead s2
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
}"#,
    );
}

#[test]
fn a_resumed_receive_keeps_the_origin_of_its_own_receiver() {
    check_worker(
        r#"type t0 = own "Inbox" { next: receiver }
type t1 = own "Seed" { first: receiver }"#,
        r#"sig g5 = (borrow view(token receiver), &mut t0) -> (bool)
sig g6 = (borrow view(token receiver), &mut t2) -> (bool)"#,
        r#"fn f1 = n1 g1 {
  slot s0 = t0
  slot s1 = t2
  addr a0 = v0 field 0 : ptr(token receiver)
  addr a1 = s0 : t0
  addr a2 = a1 field 0 : ptr(token receiver)
  addr a3 = s1 : t2
b0(v0: ptr(place t1), v1: ptr(token task)):
  address a0
  v2: ptr(token receiver) = read a0
  live s0
  address a1
  v3: bool = call rt.receive[t0] g5 (v2, &a1)
  address a2
  v4: ptr(token receiver) = read a2
  live s1
  address a3
  v5: bool = call rt.receive[t2] g6 (v4, &a3)
  v6: u8, v7: ptr(token causes) = call rt.join[t2] g2 (v1, &a3)
  dead s1
  drop a1 t0
  dead s0
  v8: u64 = const 0
  return v8
}"#,
    );
}

fn check_worker(declarations: &str, extra: &str, worker: &str) {
    let source = format!(
        r#"core v1
{declarations}
type t2 = own "Item" {{ v: u64 }}
type t3 = own "Job" {{ code: fn g1, msg: t1, child: task }}
sig g0 = (borrow view(token env), &take t3) -> () dest t2
sig g1 = (&view t1, borrow view(token task)) -> (u64)
sig g2 = (borrow view(token task), &mut t2) -> (u8, own(token causes))
sig g3 = (u64, &take t3, borrow view(fn g0), u64) -> (own(token task), u64)
sig g4 = (&take t1, own(token task)) -> ()
{extra}
inst n0 = p@0/m/entry [] []
inst n1 = p@0/m/loop_wait [] []
inst n2 = p@0/m/spawn_it [] []
fn f0 = n0 g0 {{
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
}}
{worker}
fn f2 = n2 g4 {{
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
}}
"#
    );
    apply_and_check(&source);
}

#[test]
fn returnable_refuses_frame_whose_kept_pointer_aliases_homed_owning_slot() {
    let source = r#"core v1
type t0 = own "List" { items: seq u64 }
type t1 = own "Msg" | Empty { } | Items { xs: t0 }
type t2 = own "Item" { v: u64 }
type t3 = own "Job" { code: fn g1, child: task }
sig g0 = (borrow view(token env), &take t3) -> () dest t2
sig g1 = (borrow view(token task)) -> (u64)
sig g2 = (borrow view(token task), &mut t2) -> (u8, own(token causes))
sig g3 = (u64, &take t3, borrow view(fn g0), u64) -> (own(token task), u64)
sig g4 = (own(token task)) -> ()
inst n0 = p@0/m/entry [] []
inst n1 = p@0/m/self_ptr_wait [] []
inst n2 = p@0/m/spawn_it [] []
fn f0 = n0 g0 {
  addr a0 = v2 field 0 : ptr(fn g1)
  addr a1 = v2 field 1 : ptr(token task)
  addr a2 = v0 field 0 : u64
  addr a3 = v2 : t3
b0(v0: ptr(place t2), v1: ptr(token env), v2: ptr(place t3)):
  address a0
  address a1
  address a2
  address a3
  v3: ptr(fn g1) = read a0
  v4: ptr(token task) = read a1
  v5: u64 = call v3 g1 (v4)
  store a2, v5
  drop a3 t3
  return
}
fn f1 = n1 g1 {
  slot s0 = t1
  slot s1 = t2
  addr a0 = s0 : t1
  addr a1 = a0 case 1 0 : t0
  addr a2 = s1 : t2
  addr a3 = v2 field 0 seq len : u64
b0(v0: ptr(token task)):
  live s0
  address a0
  set_case a0, 1
  address a1
  carrier a1 empty
  v1: u32 = case a0
  v3: u32 = const 1
  v4: bool = eq v1, v3
  branch v4, b1, b2
b1:
  v2: ptr(place t0) = pointer a1
  live s1
  address a2
  v5: u8, v6: ptr(token causes) = call rt.join[t2] g2 (v0, &a2)
  dead s1
  address a3
  v7: u64 = read a3
  drop a0 t1
  dead s0
  return v7
b2:
  drop a0 t1
  dead s0
  v8: u64 = const 0
  return v8
}
fn f2 = n2 g4 {
  slot s0 = t3
  addr a0 = s0 : t3
  addr a1 = a0 field 0 : ptr(fn g1)
  addr a2 = a0 field 1 : ptr(token task)
b0(v0: ptr(token task)):
  live s0
  address a0
  address a1
  address a2
  v1: ptr(fn g1) = fnref f1
  store a1, v1
  store a2, v0
  v2: u64 = const 4096
  v3: ptr(fn g0) = fnref f0
  v4: ptr(token task), v5: u64 = call rt.spawn[t3, t2] g3 (v2, &a0, v3, v2)
  v6: ptr(token task) = const 0x0
  v7: bool = eq v4, v6
  branch v7, b1, b2
b1:
  drop a0 t3
  dead s0
  return
b2:
  dead s0
  return
}
"#;
    let mut module = crate::text::parse(source).unwrap();
    crate::wf::module(&module).unwrap();
    let applied = crate::returnable::apply(&mut module);
    assert!(
        applied.represented.is_empty(),
        "frame with kept pointer aliasing homed owning slot must stay stackful: {applied:?}"
    );
    crate::residue::version(&mut module);
    crate::wf::specialized_module(&module).unwrap();
}

#[test]
fn returnable_refuses_frame_whose_homed_view_borrows_homed_owning_slot() {
    let source = r#"core v1
type t0 = own "List" { items: seq u64 }
type t1 = scoped "Span" { data: view seq u64 }
type t2 = own "Item" { v: u64 }
type t3 = own "Job" { code: fn g1, child: task }
sig g0 = (borrow view(token env), &take t3) -> () dest t2
sig g1 = (borrow view(token task)) -> (u64)
sig g2 = (borrow view(token task), &mut t2) -> (u8, own(token causes))
sig g3 = (u64, &take t3, borrow view(fn g0), u64) -> (own(token task), u64)
sig g4 = (own(token task)) -> ()
inst n0 = p@0/m/entry [] []
inst n1 = p@0/m/self_view_wait [] []
inst n2 = p@0/m/spawn_it [] []
fn f0 = n0 g0 {
  addr a0 = v2 field 0 : ptr(fn g1)
  addr a1 = v2 field 1 : ptr(token task)
  addr a2 = v0 field 0 : u64
  addr a3 = v2 : t3
b0(v0: ptr(place t2), v1: ptr(token env), v2: ptr(place t3)):
  address a0
  address a1
  address a2
  address a3
  v3: ptr(fn g1) = read a0
  v4: ptr(token task) = read a1
  v5: u64 = call v3 g1 (v4)
  store a2, v5
  drop a3 t3
  return
}
fn f1 = n1 g1 {
  slot s0 = t0
  slot s1 = t1
  slot s2 = t2
  addr a0 = s0 : t0
  addr a1 = s1 : t1
  addr a2 = a1 field 0 seq len : u64
  addr a3 = s2 : t2
b0(v0: ptr(token task)):
  live s0
  address a0
  carrier a0 empty
  live s1
  address a1
  v1: u64 = const 0
  carrier a1 slice a0, v1, v1
  live s2
  address a3
  v2: u8, v3: ptr(token causes) = call rt.join[t2] g2 (v0, &a3)
  dead s2
  address a2
  v4: u64 = read a2
  dead s1
  drop a0 t0
  dead s0
  return v4
}
fn f2 = n2 g4 {
  slot s0 = t3
  addr a0 = s0 : t3
  addr a1 = a0 field 0 : ptr(fn g1)
  addr a2 = a0 field 1 : ptr(token task)
b0(v0: ptr(token task)):
  live s0
  address a0
  address a1
  address a2
  v1: ptr(fn g1) = fnref f1
  store a1, v1
  store a2, v0
  v2: u64 = const 4096
  v3: ptr(fn g0) = fnref f0
  v4: ptr(token task), v5: u64 = call rt.spawn[t3, t2] g3 (v2, &a0, v3, v2)
  v6: ptr(token task) = const 0x0
  v7: bool = eq v4, v6
  branch v7, b1, b2
b1:
  drop a0 t3
  dead s0
  return
b2:
  dead s0
  return
}
"#;
    let mut module = crate::text::parse(source).unwrap();
    crate::wf::module(&module).unwrap();
    let applied = crate::returnable::apply(&mut module);
    assert!(
        applied.represented.is_empty(),
        "frame with homed view borrowing homed owning slot must stay stackful: {applied:?}"
    );
    crate::residue::version(&mut module);
    crate::wf::specialized_module(&module).unwrap();
}

#[test]
fn returnable_keeps_disjoint_borrow_fill_homed_slots_apart() {
    let source = r#"core v1
type t0 = own "List" { items: seq u64 }
type t1 = scoped "Span" { data: view seq u64 }
type t2 = own "Item" { v: u64 }
type t3 = own "Job" { code: fn g1, first: t0, second: t0, child: task }
sig g0 = (borrow view(token env), &take t3) -> () dest t2
sig g1 = (&mut t0, &mut t0, borrow view(token task)) -> (u64)
sig g2 = (borrow view(token task), &mut t2) -> (u8, own(token causes))
sig g3 = (u64, &take t3, borrow view(fn g0), u64) -> (own(token task), u64)
sig g4 = (&take t0, &take t0, own(token task)) -> ()
sig g5 = (&mut t0, &view t1) -> (u64)
inst n0 = p@0/m/entry [] []
inst n1 = p@0/m/two_spans [] []
inst n2 = p@0/m/spawn_it [] []
inst n3 = p@0/m/observe [] []
fn f0 = n0 g0 {
  slot s0 = t0
  slot s1 = t0
  addr a0 = v2 field 0 : ptr(fn g1)
  addr a1 = v2 field 1 : t0
  addr a2 = v2 field 2 : t0
  addr a3 = v2 field 3 : ptr(token task)
  addr a4 = v0 field 0 : u64
  addr a5 = s0 : t0
  addr a6 = s1 : t0
b0(v0: ptr(place t2), v1: ptr(token env), v2: ptr(place t3)):
  address a0
  address a1
  address a2
  address a3
  address a4
  live s0
  live s1
  address a5
  address a6
  copy a5, a1, whole move
  copy a6, a2, whole move
  v3: ptr(fn g1) = read a0
  v4: ptr(token task) = read a3
  v5: u64 = call v3 g1 (&a5, &a6, v4)
  store a4, v5
  drop a5 t0
  drop a6 t0
  dead s1
  dead s0
  return
}
fn f1 = n1 g1 {
  slot s0 = t1
  slot s1 = t1
  slot s2 = t2
  addr a0 = v0 : t0
  addr a1 = v1 : t0
  addr a2 = s0 : t1
  addr a3 = s1 : t1
  addr a4 = s2 : t2
b0(v0: ptr(place t0), v1: ptr(place t0), v2: ptr(token task)):
  address a0
  address a1
  v3: u64 = const 0
  live s0
  address a2
  carrier a2 slice a0, v3, v3
  live s2
  address a4
  v4: u8, v5: ptr(token causes) = call rt.join[t2] g2 (v2, &a4)
  dead s2
  v6: u64 = call f3 g5 (&a1, &a2)
  dead s0
  live s1
  address a3
  carrier a3 slice a1, v3, v3
  live s2
  v7: u8, v8: ptr(token causes) = call rt.join[t2] g2 (v2, &a4)
  dead s2
  v9: u64 = call f3 g5 (&a0, &a3)
  dead s1
  return v9
}
fn f2 = n2 g4 {
  slot s0 = t3
  addr a0 = s0 : t3
  addr a1 = a0 field 0 : ptr(fn g1)
  addr a2 = a0 field 1 : t0
  addr a3 = a0 field 2 : t0
  addr a4 = a0 field 3 : ptr(token task)
  addr a5 = v0 : t0
  addr a6 = v1 : t0
b0(v0: ptr(place t0), v1: ptr(place t0), v2: ptr(token task)):
  live s0
  address a0
  address a1
  address a2
  address a3
  address a4
  address a5
  address a6
  v3: ptr(fn g1) = fnref f1
  store a1, v3
  copy a2, a5, whole move
  copy a3, a6, whole move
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
fn f3 = n3 g5 extern
"#;
    let mut module = crate::text::parse(source).unwrap();
    crate::wf::module(&module).unwrap();
    let placed = crate::extent::place_slots(
        module.functions[1].body.as_ref().unwrap(),
        &module.signatures,
        16,
        &[(0, 24, 8), (1, 24, 8)],
    );
    assert_ne!(
        placed[0].1, placed[1].1,
        "borrow-fill slots must not share a frame offset: {placed:?}"
    );
    let _ = crate::returnable::apply(&mut module);
    crate::residue::version(&mut module);
    crate::wf::specialized_module(&module).unwrap();
}
