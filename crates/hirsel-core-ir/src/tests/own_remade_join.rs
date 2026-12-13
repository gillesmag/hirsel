use super::*;

#[test]
pub(super) fn a_pointer_remade_from_a_join_keeps_the_joins_state() {
    let whole = |relive: &str, mid_drop: &str, tail: &str| {
        format!(
            r#"core v1
type t0 = resource "p@0/m/R" drop f1 {{ id: u64 }}
sig g0 = (u64, borrow mut(place t0)) -> (u64)
sig g1 = (borrow mut(node t0)) -> ()
sig g2 = () -> (own(place t0))
sig g3 = () -> () dest t0
inst n0 = p@0/m/f [] []
inst n1 = p@0/m/R [] []
inst n2 = p@0/m/spare [] []
inst n3 = p@0/m/mk [] []
fn f0 = n0 g0 {{
  slot s0 = t0
  addr a0 = s0 : t0
  addr a1 = v1 : t0
  addr a2 = v4 : t0
  addr a3 = v6 : t0
b0(v0: u64, v1: ptr(place t0)):
  v8: u64 = const 0
  v2: bool = eq v0, v8
  v7: u64 = held_size t0
  live s0
  address a0
  address a1
  copy a0, a1, whole move
  drop a0 t0
  branch v2, b1, b2
b1:
{relive}  v3: ptr(place t0) = pointer a0
  jump b3(v3)
b2:
  v5: ptr(place t0) = call f2 g2 ()
  jump b3(v5)
b3(v4: ptr(place t0)):
  address a2
  call f3 g3 (&a2)
{mid_drop}  v9: ptr(place t0) = pointer a2
  jump b4(v9)
b4(v6: ptr(place t0)):
  address a3
{tail}  return v0
}}
fn f1 = n1 g1 extern
fn f2 = n2 g2 extern
fn f3 = n3 g3 extern
"#
        )
    };
    let live = "  live s0\n  call f3 g3 (&a0)\n";
    let drop_once = "  drop a3 t0\n";
    let drop_twice = "  drop a3 t0\n  drop a3 t0\n";
    wf::module(&load("whole_ok", &whole(live, "", drop_once))).unwrap();
    let err = wf::module(&load("whole_twice", &whole(live, "", drop_twice))).unwrap_err();
    assert!(err.contains("may be dropped already"), "{err}");
    let err = wf::module(&load(
        "whole_mid_drop",
        &whole(live, "  drop a2 t0\n", drop_once),
    ))
    .unwrap_err();
    assert!(err.contains("may be dropped already"), "{err}");
    let err = wf::module(&load(
        "whole_dropped_arm",
        &whole("", "", "  copy a1, a3, whole move\n"),
    ));
    err.unwrap();
    let without_write = whole("", "", drop_once).replace("  call f3 g3 (&a2)\n", "");
    let err = wf::module(&load("whole_undropped_check", &without_write)).unwrap_err();
    assert!(err.contains("may be dropped already"), "{err}");

    let field = |relive: &str, mid_drop: &str, tail: &str| {
        format!(
            r#"core v1
type t0 = resource "p@0/m/R" drop f1 {{ id: u64 }}
type t1 = own "p@0/m/Pair" {{ a: t0, b: t0 }}
sig g0 = (u64, borrow mut(place t1)) -> (u64)
sig g1 = (borrow mut(node t0)) -> ()
sig g2 = () -> (own(place t1))
sig g3 = () -> () dest t1
inst n0 = p@0/m/f [] []
inst n1 = p@0/m/R [] []
inst n2 = p@0/m/spare [] []
inst n3 = p@0/m/mk [] []
fn f0 = n0 g0 {{
  slot s0 = t1
  addr a0 = s0 : t1
  addr a1 = v1 : t1
  addr a2 = a0 field 0 : t0
  addr a3 = v4 : t1
  addr a4 = a3 field 0 : t0
  addr a5 = v6 : t0
b0(v0: u64, v1: ptr(place t1)):
  v8: u64 = const 0
  v2: bool = eq v0, v8
  v7: u64 = held_size t1
  live s0
  address a0
  address a1
  copy a0, a1, whole move
  address a2
  drop a2 t0
  branch v2, b1, b2
b1:
{relive}  v3: ptr(place t1) = pointer a0
  jump b3(v3)
b2:
  v5: ptr(place t1) = call f2 g2 ()
  jump b3(v5)
b3(v4: ptr(place t1)):
  address a3
  address a4
{mid_drop}  v9: ptr(place t0) = pointer a4
  jump b4(v9)
b4(v6: ptr(place t0)):
  address a5
{tail}  return v0
}}
fn f1 = n1 g1 extern
fn f2 = n2 g2 extern
fn f3 = n3 g3 extern
"#
        )
    };
    let live_pair = "  live s0\n  call f3 g3 (&a0)\n";
    wf::module(&load("field_ok", &field(live_pair, "", "  drop a5 t0\n"))).unwrap();
    let err = wf::module(&load("field_stale", &field("", "", "  drop a5 t0\n"))).unwrap_err();
    assert!(err.contains("may be dropped already"), "{err}");
    let err = wf::module(&load(
        "field_mid_drop",
        &field(live_pair, "  drop a4 t0\n", "  drop a5 t0\n"),
    ))
    .unwrap_err();
    assert!(err.contains("may be dropped already"), "{err}");
    let err = wf::module(&load(
        "field_parent_drop",
        &field(live_pair, "  drop a3 t1\n", "  drop a5 t0\n"),
    ))
    .unwrap_err();
    assert!(err.contains("may be dropped already"), "{err}");
}

#[test]
pub(super) fn ownership_drops_a_field_handed_on_through_a_second_join_alone() {
    let module = |a4: &str, b3: &str, tail: &str| {
        format!(
            r#"core v1
type t0 = resource "p@0/m/R" drop f1 {{ id: u64 }}
type t1 = own "p@0/m/P" {{ a: t0, b: t0 }}
sig g0 = (borrow mut(place t1), bool) -> ()
sig g1 = (borrow mut(node t0)) -> ()
sig g2 = () -> (own(place t1))
inst n0 = p@0/m/f [] []
inst n1 = p@0/m/R [] []
inst n2 = p@0/m/spare [] []
fn f0 = n0 g0 {{
  slot s0 = t1
  addr a0 = s0 : t1
  addr a1 = v0 : t1
  addr a2 = v5 : t1
  addr a3 = a2 field 0 : t0
  addr a4 = {a4} : t0
  addr a5 = v7 : t0
  addr a6 = a0 field 1 : t0
b0(v0: ptr(place t1), v1: bool):
  v2: u64 = held_size t1
  live s0
  address a0
  address a1
  copy a0, a1, whole move
  branch v1, b1, b2
b1:
  v3: ptr(place t1) = pointer a0
  jump b3(v3)
b2:
  v4: ptr(place t1) = call f2 g2 ()
  jump b3(v4)
b3(v5: ptr(place t1)):
  address a2
  address a3
{b3}b4(v7: ptr(place t0)):
  address a5
{tail}  return
}}
fn f1 = n1 g1 extern
fn f2 = n2 g2 extern
"#
        )
    };
    let (field, on) = (
        "a2 field 1",
        "  address a4\n  v6: ptr(place t0) = pointer a4\n  jump b4(v6)\n",
    );
    let tail = "  drop a5 t0\n  drop a3 t0\n";
    wf::module(&load("sibling", &module(field, on, tail)))
        .expect("dropping the handed-on field leaves its sibling to drop");
    for (name, tail) in [
        ("whole", "  drop a5 t0\n  drop a2 t1\n"),
        ("field", "  drop a5 t0\n  drop a4 t0\n"),
    ] {
        let err = wf::module(&load(name, &module(field, on, tail))).unwrap_err();
        assert!(err.contains("may be dropped already"), "{name}: {err}");
    }
    let beside = "  address a4\n  v6: ptr(place t0) = pointer a4\n  address a6\n  drop a6 t0\n  jump b4(v6)\n";
    let unnamed = module("a0 field 0", beside, "  drop a2 t1\n");
    let err = wf::module(&load("beside", &unnamed)).unwrap_err();
    assert!(err.contains("may be dropped already"), "{err}");
    let either = r#"core v1
type t0 = resource "p@0/m/R" drop f1 { id: u64 }
type t1 = own "p@0/m/P" { a: t0, b: t0 }
type t2 = own "p@0/m/Q" { x: t1, y: t1 }
sig g0 = (borrow mut(place t2), bool, borrow mut(place t0)) -> ()
sig g1 = (borrow mut(node t0)) -> ()
inst n0 = p@0/m/f [] []
inst n1 = p@0/m/R [] []
fn f0 = n0 g0 {
  slot s0 = t2
  addr a0 = s0 : t2
  addr a1 = v0 : t2
  addr a2 = a0 field 0 : t1
  addr a3 = a2 field 1 : t0
  addr a4 = v5 : t1
  addr a5 = a4 field 1 : t0
  addr a6 = v2 : t0
  addr a7 = a0 field 1 : t1
b0(v0: ptr(place t2), v1: bool, v2: ptr(place t0)):
  v3: u64 = held_size t2
  live s0
  address a0
  address a1
  copy a0, a1, whole move
  address a2
  address a3
  address a6
  address a7
  branch v1, b1, b2
b1:
  v4: ptr(place t1) = pointer a2
  jump b3(v4)
b2:
  v6: ptr(place t1) = pointer a7
  jump b3(v6)
b3(v5: ptr(place t1)):
  address a4
  address a5
  drop a3 t0
  v7: u64 = held_size t0
  copy a5, a6, whole move
  drop a2 t1
  return
}
fn f1 = n1 g1 extern
"#;
    let err = wf::module(&load("either", either)).unwrap_err();
    assert!(err.contains("may be dropped already"), "{err}");
}
