use super::*;

#[test]
pub(super) fn shared_slots_keep_every_use_inside_its_storage() {
    let text = "core v1\nsig g0 = (i32, i32) -> (i32)\ninst n0 = p@0/m/f [] []\nfn f0 = n0 g0 {\n  slot s0 = i32\n  slot s1 = i32\n  addr a0 = s0 : i32\n  addr a1 = s1 : i32\nb0(v0: i32, v1: i32):\n  v2: bool = lt v0, v1\n  branch v2, b1, b2\nb1:\n  live s1\n  jump b3\nb2:\n  live s0\n  address a0\n  store a0, v0\n  v3: i32 = read a0\n  dead s0\n  jump b3\nb3:\n  address a1\n  store a1, v1\n  v4: i32 = read a1\n  dead s1\n  return v4\n}\n";
    let mut m = parse(text).unwrap();
    wf::module(&m).expect("the unshared body is well formed");
    let signatures = m.signatures.clone();
    crate::extent::share_slots(m.functions[0].body.as_mut().unwrap(), &signatures);
    wf::module(&m).expect("sharing keeps it well formed");
}

#[test]
fn shared_slots_keep_what_a_lend_copy_views() {
    let mut m = load(
        "lent_home",
        r#"core v1
type t0 = own "app@1/main/Leaf" { x: u64 }
type t1 = own "app@1/main/Holder" { b: box t0 }
pointee p0 = node box t0
sig g0 = (&view t1, &view t1) -> (u64)
inst n0 = app@1/main/f [] []
fn f0 = n0 g0 {
  slot s0 = t1
  slot s1 = t1
  slot s2 = t1
  addr a0 = v0 : t1
  addr a1 = v1 : t1
  addr a2 = s0 : t1
  addr a3 = s1 : t1
  addr a4 = s2 : t1
  addr a5 = s2 field 0 : ptr p0
  addr a6 = v2 field 0 : u64
b0(v0: ptr(place t1), v1: ptr(place t1)):
  live s0
  address a0
  address a2
  copy a2, a0, whole lend
  live s2
  address a4
  copy a4, a2, whole lend
  live s1
  address a1
  address a3
  copy a3, a1, whole lend
  address a5
  v2: ptr p0 = read a5
  address a6
  v3: u64 = read a6
  return v3
}
"#,
    );
    wf::module(&m).expect("the unshared body is well formed");
    crate::extent::share_slots(m.functions[0].body.as_mut().unwrap(), &m.signatures);
    wf::module(&m).expect("sharing keeps it well formed");
}

#[test]
fn shared_slots_keep_a_lend_copy_destination_apart() {
    let mut m = load(
        "lent_destination",
        r#"core v1
type t0 = own "app@1/main/Leaf" { x: u64 }
type t1 = own "app@1/main/Holder" { b: box t0 }
pointee p0 = node box t0
pointee p1 = place t1
sig g0 = (&take t1, &view t1) -> (u64)
inst n0 = app@1/main/f [] []
fn f0 = n0 g0 {
  slot s0 = t1
  slot s1 = t1
  slot s2 = t1
  addr a0 = v0 : t1
  addr a1 = v1 : t1
  addr a2 = s0 : t1
  addr a3 = s1 : t1
  addr a4 = s0 field 0 : ptr p0
  addr a5 = v3 field 0 : ptr p0
  addr a6 = v4 field 0 : u64
  addr a7 = s2 : t1
b0(v0: ptr(place t1), v1: ptr(place t1)):
  live s2
  address a0
  address a7
  copy a7, a0, whole move
  live s0
  address a2
  copy a2, a7, whole lend
  address a4
  v2: ptr p0 = read a4
  dead s0
  live s1
  address a1
  address a3
  copy a3, a1, whole lend
  v3: ptr p1 = pointer a3
  drop a7 t1
  dead s2
  address a5
  v4: ptr p0 = read a5
  address a6
  v5: u64 = read a6
  dead s1
  return v5
}
"#,
    );
    wf::module(&m).expect("the unshared body is well formed");
    crate::extent::share_slots(m.functions[0].body.as_mut().unwrap(), &m.signatures);
    wf::module(&m).expect("sharing keeps it well formed");
}

#[test]
pub(super) fn sharing_preserves_conditional_initialization() {
    let mut m = load(
        "flags",
        r#"core v1
sig g0 = (bool) -> (u64)
inst n0 = p@0/m/f [] []
fn f0 = n0 g0 {
  slot s0 = bool
  slot s1 = bool
  slot s2 = u64
  addr a0 = s0 : bool
  addr a1 = s1 : bool
  addr a2 = s2 : u64
b0(v0: bool):
  live s0
  address a0
  store a0, v0
  dead s0
  live s1
  live s2
  address a1
  address a2
  v1: bool = const false
  store a1, v1
  v2: u64 = const 5
  branch v0, b1, b2
b1:
  store a2, v2
  v3: bool = const true
  store a1, v3
  jump b2
b2:
  v4: bool = read a1
  branch v4, b3, b4
b3:
  v5: u64 = read a2
  return v5
b4:
  return v2
}
"#,
    );
    wf::module(&m).unwrap();
    crate::extent::share_slots(m.functions[0].body.as_mut().unwrap(), &m.signatures);
    wf::module(&m).unwrap();
}

#[test]
fn forward_inputs_and_moves_forward_wide_take_and_view_safely() {
    let m = load(
        "wide_take_and_view",
        r#"core v1
type t0 = own "app@1/main/Leaf" { x: u64 }
type t1 = own "app@1/main/Wide" { a: u64, b: box t0, rest: array 62 u64 }
sig g0 = (&view t1) -> (u64)
sig g1 = (&take t1, u64) -> (u64)
inst n0 = app@1/main/inspect [] []
inst n1 = app@1/main/take_chain [] []
inst n2 = app@1/main/view_call [] []
fn f0 = n0 g0 {
  addr a0 = v0 : t1
  addr a1 = a0 field 0 : u64
b0(v0: ptr(place t1)):
  address a0
  address a1
  v1: u64 = read a1
  return v1
}
fn f1 = n1 g1 {
  slot s0 = t1
  slot s1 = t1
  addr a0 = v0 : t1
  addr a1 = s0 : t1
  addr a2 = s0 field 0 : u64
  addr a3 = s1 : t1
b0(v0: ptr(place t1), v1: u64):
  live s0
  address a0
  address a1
  copy a1, a0, whole move
  address a2
  store a2, v1
  live s1
  address a3
  copy a3, a1, whole move
  dead s0
  v2: u64 = call f0 g0 (&a3)
  drop a3 t1
  dead s1
  return v2
}
fn f2 = n2 g0 {
  slot s0 = t1
  addr a0 = v0 : t1
  addr a1 = s0 : t1
b0(v0: ptr(place t1)):
  live s0
  address a0
  address a1
  copy a1, a0, whole lend
  v1: u64 = call f0 g0 (&a1)
  dead s0
  return v1
}
"#,
    );
    wf::module(&m).unwrap();
    let recipes = hirsel_core_layout::compute(&m.types).unwrap();
    let after_inputs = crate::extent::forward_inputs(std::borrow::Cow::Borrowed(&m), &recipes);
    let after_moves = crate::extent::forward_moves(after_inputs, &recipes);
    for idx in [1usize, 2usize] {
        let body = after_moves.functions[idx].body.as_ref().unwrap();
        assert!(
            !body.insts.iter().any(|i| matches!(i, Inst::Copy { .. })),
            "f{idx} still has a copy: {:?}",
            body.insts
        );
    }
}

#[test]
fn shared_slots_keep_anchored_call_dest_apart_from_join_arm() {
    let mut m = load(
        "anchored_dest_join",
        r#"core v1
type t0 = resource "p@0/m/R" drop f1 { id: u64 }
sig g0 = (bool, &take t0) -> () dest t0
sig g1 = (borrow mut(node t0)) -> ()
sig g2 = (&view t0) -> () dest view t0 in (0)
sig g3 = () -> () dest t0
inst n0 = p@0/m/f [] []
inst n1 = p@0/m/R [] []
inst n2 = p@0/m/slice [] []
inst n3 = p@0/m/mk [] []
fn f0 = n0 g0 {
  slot s0 = t0
  slot s1 = t0
  slot s2 = t0
  slot s3 = t0
  addr a0 = v0 : t0
  addr a1 = v2 : t0
  addr a2 = s0 : t0
  addr a3 = s1 : t0
  addr a4 = s2 : t0
  addr a5 = s3 : t0
  addr a6 = v5 : t0
b0(v0: ptr(place t0), v1: bool, v2: ptr(place t0)):
  live s0
  address a1
  address a2
  copy a2, a1, whole move
  branch v1, b1, b2
b1:
  live s1
  address a3
  call f2 g2 (&a3, &a2)
  dead s1
  live s3
  address a5
  call f3 g3 (&a5)
  v3: ptr(place t0) = pointer a5
  jump b3(v3)
b2:
  live s2
  address a4
  call f3 g3 (&a4)
  v4: ptr(place t0) = pointer a4
  jump b3(v4)
b3(v5: ptr(place t0)):
  drop a2 t0
  dead s0
  address a0
  address a6
  copy a0, a6, whole move
  return
}
fn f1 = n1 g1 extern
fn f2 = n2 g2 extern
fn f3 = n3 g3 extern
"#,
    );
    wf::module(&m).expect("unshared body is well formed");
    let before = m.functions[0].body.as_ref().unwrap().slots.len();
    crate::extent::share_slots(m.functions[0].body.as_mut().unwrap(), &m.signatures);
    let body = m.functions[0].body.as_ref().unwrap();
    assert_eq!(
        body.slots.len(),
        before,
        "anchored call dest s1 must not merge with join arm s2"
    );
    wf::module(&m).expect("sharing keeps anchored call dest apart from join arm");
}

#[test]
fn shared_slots_keep_region_anchored_call_dest_apart() {
    let mut m = load(
        "region_anchored_dest_join",
        r#"core v1
type t0 = scoped "View" { data: view seq u8 }
pointee p0 = token region
sig g0 = (bool) -> ()
sig g1 = (borrow view p0) -> () dest t0 keep (result from region 0)
inst n0 = p@0/m/f [] []
inst n1 = p@0/m/reg_view [] []
fn f0 = n0 g0 {
  slot s0 = t0
  slot s1 = t0
  slot s2 = t0
  slot s3 = t0
  addr a0 = s0 : t0
  addr a1 = s1 : t0
  addr a2 = s2 : t0
  addr a3 = v4 : t0
  addr a4 = s3 : t0
b0(v0: bool):
  v1: ptr p0 = region_open
  branch v0, b1, b2
b1:
  live s0
  address a0
  call f1 g1 (&a0, v1)
  dead s0
  live s2
  address a2
  carrier a2 empty
  v2: ptr(place t0) = pointer a2
  jump b3(v2)
b2:
  live s1
  address a1
  carrier a1 empty
  v3: ptr(place t0) = pointer a1
  jump b3(v3)
b3(v4: ptr(place t0)):
  region_close v1
  live s3
  address a3
  address a4
  copy a4, a3, whole
  dead s3
  return
}
fn f1 = n1 g1 extern
"#,
    );
    wf::module(&m).expect("unshared body is well formed");
    let before = m.functions[0].body.as_ref().unwrap().slots.len();
    crate::extent::share_slots(m.functions[0].body.as_mut().unwrap(), &m.signatures);
    let body = m.functions[0].body.as_ref().unwrap();
    assert_eq!(
        body.addresses[0].base,
        AddressBase::Slot(SlotId(0)),
        "region-anchored dest s0 keeps its own home"
    );
    assert_ne!(
        body.addresses[0].base,
        body.addresses[1].base,
        "region-anchored dest s0 must not merge with join arm s1 (slots: {} -> {})",
        before,
        body.slots.len()
    );
    wf::module(&m).expect("sharing keeps region-anchored call dest apart from join arm");
}
