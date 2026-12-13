use super::*;
use crate::decode::DecodeBudget;
use crate::wf::{Error, RefusalKind};

fn refusal(name: &str, text: &str) -> Result<(), (RefusalKind, Option<u32>)> {
    match wf::module_with_budget(&load(name, text), &DecodeBudget::built().debit()) {
        Ok(()) => Ok(()),
        Err(Error::Own(r)) => Err((r.kind, r.block)),
        Err(e) => panic!("{name}: {e}"),
    }
}

const HOLDER: &str = r#"core v1
type t0 = own "app@1/main/Leaf" { x: u64 }
type t1 = own "app@1/main/Holder" { b: box t0 }
pointee p0 = node box t0
sig g0 = (&take t1) -> ()
inst n0 = app@1/main/f [] []
fn f0 = n0 g0 {
  slot s0 = t1
  addr a0 = v0 : t1
  addr a1 = v0 field 0 : ptr p0
  addr a2 = s0 field 0 : ptr p0
  addr a3 = s0 : t1
b0(v0: ptr(place t1)):
  live s0
  address a0
  address a1
  address a2
  address a3
"#;

const BOX: &str = r#"core v1
type t0 = own "app@1/main/Leaf" { x: u64 }
pointee p0 = node box t0
"#;

#[test]
pub(super) fn a_borrowed_box_stored_into_a_holder_is_a_forged_owner() {
    let body = |read: &str, drops: &str| {
        format!(
            "{HOLDER}  v1: ptr p0 = {read} a1\n  store a2, v1\n{drops}  dead s0\n  return\n}}\n"
        )
    };
    assert_eq!(
        refusal("forged", &body("read", "  drop a0 t1\n  drop a3 t1\n")),
        Err((RefusalKind::ForgedOwner, Some(0)))
    );
    assert_eq!(refusal("moved", &body("take", "  drop a3 t1\n")), Ok(()));
}

#[test]
pub(super) fn a_taken_box_word_leaves_its_holder_dropped() {
    let body =
        |after: &str| format!("{HOLDER}  v1: ptr p0 = take a1\n{after}  dead s0\n  return\n}}\n");
    assert_eq!(
        refusal("taken_read", &body("  v2: ptr p0 = read a1\n")),
        Err((RefusalKind::UseDropped, Some(0)))
    );
    assert_eq!(
        refusal("taken_drop", &body("  drop a0 t1\n")),
        Err((RefusalKind::DoubleDrop, Some(0)))
    );
}

#[test]
pub(super) fn one_owner_given_to_two_own_parameters_is_consumed_twice() {
    let module = |sig: &str, args: &str| {
        format!(
            "{BOX}sig g0 = (own p0) -> ()
sig g1 = {sig}
inst n0 = app@1/main/f [] []
inst n1 = app@1/main/g [] []
fn f0 = n0 g0 {{
b0(v0: ptr p0):
  v1: u64 = const 0
  call f1 g1 ({args})
  return
}}
fn f1 = n1 g1 extern
"
        )
    };
    assert_eq!(
        refusal("given_twice", &module("(own p0, own p0) -> ()", "v0, v0")),
        Err((RefusalKind::DoubleConsume, Some(0)))
    );
    assert_eq!(
        refusal("given_once", &module("(own p0, u64) -> ()", "v0, v1")),
        Ok(())
    );
}

#[test]
pub(super) fn a_loop_freeing_its_owner_each_trip_is_consumed_twice() {
    let module = |again: &str| {
        format!(
            "{BOX}sig g0 = (own p0, bool) -> ()
inst n0 = app@1/main/f [] []
fn f0 = n0 g0 {{
b0(v0: ptr p0, v1: bool):
  v2: u64 = const 8
  jump b1(v0)
b1(v3: ptr p0):
  free v3 charge v2
  branch v1, {again}, b2
b2:
  return
}}
"
        )
    };
    assert_eq!(
        refusal("loop_free", &module("b1(v3)")),
        Err((RefusalKind::DoubleConsume, Some(1)))
    );
    assert_eq!(refusal("free_once", &module("b2")), Ok(()));
}

#[test]
pub(super) fn a_consumed_owner_is_neither_used_nor_given_twice() {
    let module = |body: &str| {
        format!(
            "{BOX}sig g0 = (own p0) -> ()
sig g1 = (borrow view p0) -> ()
inst n0 = app@1/main/f [] []
inst n1 = app@1/main/g [] []
fn f0 = n0 g0 {{
b0(v0: ptr p0):
  v1: u64 = const 8
{body}
b2:
  return
}}
fn f1 = n1 g1 extern
"
        )
    };
    let free = "  free v0 charge v1\n";
    let borrow = "  call f1 g1 (v0)\n";
    assert_eq!(
        refusal(
            "borrow_freed",
            &module(&format!("{free}{borrow}  jump b1\nb1:\n  jump b2"))
        ),
        Err((RefusalKind::UseAfterConsume, Some(0)))
    );
    assert_eq!(
        refusal(
            "freed_borrowed",
            &module(&format!("{borrow}{free}  jump b1\nb1:\n  jump b2"))
        ),
        Ok(())
    );
    let freed_then_given =
        format!("{free}  jump b1(v0)\nb1(v2: ptr p0):\n  free v2 charge v1\n  jump b2");
    assert_eq!(
        refusal("edge_freed", &module(&freed_then_given)),
        Err((RefusalKind::DoubleConsume, Some(0)))
    );
    let edge = "  jump b1(v0, v0)\nb1(v2: ptr p0, v3: ptr p0):\n  free v2 charge v1\n  free v3 charge v1\n  jump b2";
    assert_eq!(
        refusal("edge_twice", &module(edge)),
        Err((RefusalKind::DoubleConsume, Some(0)))
    );
}

#[test]
pub(super) fn a_join_of_an_owner_and_a_borrow_is_refused() {
    let module = |other: &str| {
        format!(
            "{BOX}sig g0 = (own p0, borrow view p0, bool) -> ()
inst n0 = app@1/main/f [] []
fn f0 = n0 g0 {{
b0(v0: ptr p0, v1: ptr p0, v2: bool):
  v3: ptr p0 = const 0x0
  branch v2, b1(v0), b1({other})
b1(v4: ptr p0):
  return
}}
"
        )
    };
    assert_eq!(
        refusal("owner_or_borrow", &module("v1")),
        Err((RefusalKind::ModeJoin, Some(1)))
    );
    assert_eq!(refusal("owner_or_null", &module("v3")), Ok(()));
}

#[test]
pub(super) fn a_borrow_stored_into_a_mut_parameter_is_one_the_signature_keeps() {
    let module = |sig: &str, value: &str| {
        format!(
            r#"core v1
type t0 = scoped "app@1/main/View" {{ p: ptr p0 }}
pointee p0 = place u64
sig g0 = {sig}
inst n0 = app@1/main/f [] []
fn f0 = n0 g0 {{
  addr a0 = v1 field 0 : ptr p0
  addr a1 = v0 : u64
b0(v0: ptr p0, v1: ptr(place t0)):
  address a0
{value}  return
}}
"#
        )
    };
    let param = "  store a0, v0\n";
    assert_eq!(
        refusal(
            "kept_borrow",
            &module("(borrow view p0, &mut t0) -> ()", param)
        ),
        Err((RefusalKind::BorrowEscape, Some(0)))
    );
    let place = "  address a1\n  v2: ptr p0 = pointer a1\n  store a0, v2\n";
    assert_eq!(
        refusal("unkept", &module("(&view u64, &mut t0) -> ()", place)),
        Err((RefusalKind::BorrowEscape, Some(0)))
    );
    assert_eq!(
        refusal(
            "kept",
            &module("(&view u64, &mut t0) -> () keep (1 from 0)", place)
        ),
        Ok(())
    );
}

#[test]
pub(super) fn a_projected_borrow_stored_into_a_mut_parameter_keeps_its_anchor() {
    let module = |from: &str, init: &str| {
        format!(
            r#"core v1
type t0 = scoped "app@1/main/View" {{ p: ptr p0 }}
type t1 = own "app@1/main/Cell" {{ x: u64 }}
pointee p0 = place t1
sig g0 = (&view t1, &mut t0) -> () keep (1 from 0)
sig g1 = (&view t1) -> (borrow(place t1)) in (0)
sig g2 = () -> () dest t1
inst n0 = app@1/main/f [] []
inst n1 = app@1/main/id [] []
inst n2 = app@1/main/mk [] []
fn f0 = n0 g0 {{
  slot s0 = t1
  addr a0 = v1 field 0 : ptr p0
  addr a1 = {from} : t1
b0(v0: ptr p0, v1: ptr(place t0)):
  live s0
  address a0
  address a1
{init}  v2: ptr p0 = call f1 g1 (&a1)
  store a0, v2
  dead s0
  return
}}
fn f1 = n1 g1 {{
b0(v0: ptr(place t1)):
  return v0
}}
fn f2 = n2 g2 extern
"#
        )
    };
    let err = wf::specialized_module(&load(
        "projected_local",
        &module("s0", "  call f2 g2 (&a1)\n"),
    ))
    .unwrap_err();
    assert!(
        err.contains("a borrow of a local slot kept in a place the caller lent"),
        "{err}"
    );
    wf::specialized_module(&load("projected_kept", &module("v0", "")))
        .expect("the anchor argument is the kept parameter");
}

#[test]
pub(super) fn releasing_a_borrowed_counted_holder_is_a_forged_owner() {
    let module = |read: &str| {
        format!(
            r#"core v1
type t0 = own "app@1/main/Data" {{ v: u64 }}
type t1 = own "app@1/main/H" {{ r: rc t0 }}
pointee p0 = node rc t0
sig g0 = (&take t1) -> ()
inst n0 = app@1/main/f [] []
fn f0 = n0 g0 {{
  addr a0 = v0 field 0 : ptr p0
b0(v0: ptr(place t1)):
  address a0
  v1: ptr p0 = {read} a0
  release v1 rc t0
  return
}}
"#
        )
    };
    assert_eq!(
        refusal("release_borrowed", &module("read")),
        Err((RefusalKind::ForgedOwner, Some(0)))
    );
    assert_eq!(refusal("release_taken", &module("take")), Ok(()));
}

fn lists(body: &str, fail: &str) -> String {
    format!(
        r#"core v1
type t0 = own "app@1/main/List" {{ items: seq u64 }}
sig g0 = () -> ()
inst n0 = app@1/main/f [] []
fn f0 = n0 g0 {{
  slot s0 = t0
  slot s1 = t0
  addr a0 = s0 : t0
  addr a1 = s1 : t0
  addr a2 = s0 field 0 seq data : ptr(storage seq u64)
b0:
  live s0
  live s1
  v0: u64 = const 8
  v5: u64 = const 64
  v1: ptr(storage seq u64), v2: u64 = alloc for seq u64 capacity v0 align 8 charge v5
  v3: ptr(storage seq u64) = const 0x0
  v4: bool = ne v1, v3
  branch v4, b1, {fail}
b1:
  address a0
  carrier a0 block v1, v0, v0
{body}  dead s1
  dead s0
  return
{fail}:
  dead s1
  dead s0
  return
}}
"#
    )
}

#[test]
pub(super) fn an_installed_block_belongs_to_its_carrier() {
    let body = |body: &str| lists(body, "b2");
    assert_eq!(
        refusal(
            "freed_installed",
            &body("  free v1 charge v5\n  drop a0 t0\n")
        ),
        Err((RefusalKind::DoubleConsume, Some(1)))
    );
    assert_eq!(
        refusal(
            "installed_twice",
            &body("  address a1\n  carrier a1 block v1, v0, v0\n  drop a0 t0\n  drop a1 t0\n")
        ),
        Err((RefusalKind::DoubleConsume, Some(1)))
    );
    assert_eq!(refusal("installed_once", &body("  drop a0 t0\n")), Ok(()));
}
