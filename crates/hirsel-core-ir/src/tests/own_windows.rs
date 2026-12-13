use super::*;

#[test]
pub(super) fn mutable_call_compares_byte_windows_of_one_record() {
    let body = |at: u64| {
        format!(
            r#"core v1
type t0 = own "p@0/m/Frame" {{ bytes: array 4096 u8 }}
sig g0 = (borrow mut(place t0)) -> ()
sig g1 = (borrow mut(place u64), &mut u64) -> ()
inst n0 = p@0/m/f [] []
inst n1 = p@0/m/park [] []
fn f0 = n0 g0 {{
  addr a0 = v0 byte v1 : u64
  addr a1 = v0 byte v3 : u64
  addr a2 = v4 : u64
b0(v0: ptr(place t0)):
  v1: u64 = const 8
  address a0
  v2: ptr(place u64) = pointer a0
  v3: u64 = const {at}
  address a1
  v4: ptr(place u64) = pointer a1
  address a2
  call f1 g1 (v2, &a2)
  return
}}
fn f1 = n1 g1 extern
"#
        )
    };
    wf::module(&load("apart", &body(16))).expect("disjoint record windows");
    for at in [12, 4] {
        let err = wf::module(&load("shared", &body(at))).unwrap_err();
        assert!(
            err.contains("v2: a mut place overlaps argument 1"),
            "{at}: {err}"
        );
    }
}

#[test]
pub(super) fn mutable_call_keeps_a_field_inside_its_byte_window() {
    let body = |at: u64| {
        format!(
            r#"core v1
type t0 = own "p@0/m/Pair" {{ a: u64, b: u64 }}
type t1 = own "p@0/m/Frame" {{ bytes: array 4096 u8 }}
sig g0 = (borrow mut(place t1)) -> ()
sig g1 = (&mut u64, &view u64) -> ()
inst n0 = p@0/m/f [] []
inst n1 = p@0/m/observe [] []
fn f0 = n0 g0 {{
  addr a0 = v0 byte v1 : t0
  addr a1 = v2 : t0
  addr a2 = a1 field 1 : u64
  addr a3 = v0 byte v3 : u64
  addr a4 = v4 : u64
b0(v0: ptr(place t1)):
  v1: u64 = const 16
  address a0
  v2: ptr(place t0) = pointer a0
  v3: u64 = const {at}
  address a3
  v4: ptr(place u64) = pointer a3
  address a1
  address a2
  address a4
  call f1 g1 (&a4, &a2)
  return
}}
fn f1 = n1 g1 extern
"#
        )
    };
    for at in [32, 8] {
        wf::module(&load("apart", &body(at))).unwrap_or_else(|e| panic!("{at}: {e}"));
    }
    let err = wf::module(&load("shared", &body(24))).unwrap_err();
    assert!(err.contains("a4: a mut place overlaps argument 1"), "{err}");
}

#[test]
pub(super) fn mutable_call_follows_byte_windows_through_a_join() {
    let body = |at: u64| {
        format!(
            r#"core v1
type t0 = own "p@0/m/Frame" {{ bytes: array 4096 u8 }}
sig g0 = (borrow mut(place t0)) -> ()
sig g1 = (&mut u64, &view u64) -> ()
inst n0 = p@0/m/f [] []
inst n1 = p@0/m/observe [] []
fn f0 = n0 g0 {{
  addr a0 = v0 byte v1 : u64
  addr a1 = v0 byte v3 : u64
  addr a2 = v0 byte v5 : u64
  addr a3 = v6 : u64
  addr a4 = v8 : u64
b0(v0: ptr(place t0)):
  v1: u64 = const 32
  address a0
  v2: ptr(place u64) = pointer a0
  v3: u64 = const 48
  address a1
  v4: ptr(place u64) = pointer a1
  v5: u64 = const {at}
  address a2
  v6: ptr(place u64) = pointer a2
  v7: bool = const true
  branch v7, b1, b2
b1:
  jump b3(v2)
b2:
  jump b3(v4)
b3(v8: ptr(place u64)):
  address a3
  address a4
  call f1 g1 (&a3, &a4)
  return
}}
fn f1 = n1 g1 extern
"#
        )
    };
    for at in [8, 56] {
        wf::module(&load("apart", &body(at))).unwrap_or_else(|e| panic!("{at}: {e}"));
    }
    let err = wf::module(&load("shared", &body(48))).unwrap_err();
    assert!(err.contains("a3: a mut place overlaps argument 1"), "{err}");
}

#[test]
pub(super) fn a_dangling_view_spoils_only_its_byte_window() {
    let body = |at: u64| {
        format!(
            r#"core v1
type t0 = own "p@0/m/Pair" {{ a: u64, b: u64 }}
type t1 = own "p@0/m/Frame" {{ bytes: array 4096 u8 }}
sig g0 = (&mut t0, borrow mut(place t1)) -> ()
sig g1 = (&view t0) -> () dest view t0 in (0)
sig g2 = (&mut t0) -> ()
inst n0 = p@0/m/f [] []
inst n1 = p@0/m/lend [] []
inst n2 = p@0/m/poke [] []
fn f0 = n0 g0 {{
  addr a0 = v0 : t0
  addr a1 = v1 byte v2 : t0
  addr a2 = v3 : t0
  addr a3 = v1 byte v4 : u64
  addr a4 = v5 : u64
b0(v0: ptr(place t0), v1: ptr(place t1)):
  v2: u64 = const 16
  address a1
  v3: ptr(place t0) = pointer a1
  v4: u64 = const {at}
  address a3
  v5: ptr(place u64) = pointer a3
  address a0
  address a2
  call f1 g1 (&a2, &a0)
  call f2 g2 (&a0)
  address a4
  v6: u64 = read a4
  return
}}
fn f1 = n1 g1 extern
fn f2 = n2 g2 extern
"#
        )
    };
    for at in [32, 8] {
        wf::module(&load("apart", &body(at))).unwrap_or_else(|e| panic!("{at}: {e}"));
    }
    let err = wf::module(&load("shared", &body(24))).unwrap_err();
    assert!(
        err.contains("a4: parameter 1[16..32]:t0[..] is used where it may be dropped"),
        "{err}"
    );
}

#[test]
pub(super) fn mutable_call_tells_fields_of_one_homed_record_apart() {
    let body = |other: &str| {
        format!(
            r#"core v1
type t0 = own "p@0/m/Pair" {{ a: u64, b: u64 }}
type t1 = own "p@0/m/Frame" {{ bytes: array 4096 u8 }}
sig g0 = (borrow mut(place t1)) -> ()
sig g1 = (&mut u64, &mut u64) -> ()
inst n0 = p@0/m/f [] []
inst n1 = p@0/m/swap [] []
fn f0 = n0 g0 {{
  addr a0 = v0 byte v1 : t0
  addr a1 = v2 : t0
  addr a2 = a1 field 0 : u64
  addr a3 = {other} : u64
b0(v0: ptr(place t1)):
  v1: u64 = const 16
  address a0
  v2: ptr(place t0) = pointer a0
  address a1
  address a2
  address a3
  call f1 g1 (&a2, &a3)
  return
}}
fn f1 = n1 g1 extern
"#
        )
    };
    wf::module(&load("apart", &body("a1 field 1"))).expect("two fields");
    let err = wf::module(&load("shared", &body("v0 byte v1"))).unwrap_err();
    assert!(err.contains("a2: a mut place overlaps"), "{err}");
}

#[test]
pub(super) fn replacing_a_frame_view_ends_its_old_borrow() {
    let source = |replacement: &str| {
        format!(
            r#"core v1
type t0 = own "p@0/m/Row" {{ a: u64, b: u64, c: u64 }}
type t1 = own "p@0/m/Frame" {{ bytes: array 4096 u8 }}
sig g0 = (&mut t0, &view t0, borrow mut(place t1)) -> ()
sig g1 = (&view t0) -> () dest view t0 in (0)
sig g2 = (&mut t0) -> ()
inst n0 = p@0/m/resume [] []
inst n1 = p@0/m/lend [] []
inst n2 = p@0/m/update [] []
fn f0 = n0 g0 {{
  addr a0 = v0 : t0
  addr a1 = v1 : t0
  addr a2 = v2 byte v3 : t0
  addr a3 = v4 : t0
  addr a4 = a3 field 0 : u64
  addr a5 = v2 byte v6 : t0
b0(v0: ptr(place t0), v1: ptr(place t0), v2: ptr(place t1)):
  v3: u64 = const 2304
  address a2
  v4: ptr(place t0) = pointer a2
  v6: u64 = const 2312
  address a0
  address a1
  address a3
  address a4
  address a5
  call f1 g1 (&a3, &a0)
  {replacement}
  call f2 g2 (&a0)
  v5: u64 = read a4
  return
}}
fn f1 = n1 g1 extern
fn f2 = n2 g2 extern
"#
        )
    };
    wf::module(&load("replacement", &source("call f1 g1 (&a3, &a1)"))).unwrap();
    for partial in [
        "",
        "call f1 g1 (&a5, &a1)",
        "call f2 g2 (&a3)",
        "call f1 g1 (&a3, &a0)",
    ] {
        let err = wf::module(&load("stale", &source(partial))).unwrap_err();
        assert!(
            err.contains("a4: parameter 2[2304..2328]:t0[..] is used where it may be dropped"),
            "{err}"
        );
    }
}

#[test]
pub(super) fn a_rows_borrow_words_are_proven_apart_where_they_are_filled() {
    let words = |second: &str| {
        format!(
            r#"core v1
type t0 = scoped "p@0/m/Env" {{ c0: ptr p0, c1: ptr p0 }}
pointee p0 = place u64
pointee p1 = place t0
sig g0 = () -> (u64)
sig g1 = (borrow view p1) -> (u64)
sig g2 = (&mut u64, &mut u64) -> (u64)
inst n0 = p@0/m/fill [] []
inst n1 = p@0/m/body [] []
inst n2 = p@0/m/write [] []
fn f0 = n0 g0 {{
  slot s0 = u64
  slot s1 = u64
  slot s2 = t0
  addr a0 = s0 : u64
  addr a1 = s1 : u64
  addr a2 = s2 : t0
  addr a3 = a2 field 0 : ptr p0
  addr a4 = a2 field 1 : ptr p0
b0:
  live s0
  live s1
  live s2
  address a0
  address a1
  v0: u64 = const 5
  store a0, v0
  store a1, v0
  v1: ptr p0 = pointer a0
  v2: ptr p0 = pointer {second}
  address a2
  address a3
  address a4
  store a3, v1
  store a4, v2
  v3: ptr p1 = pointer a2
  jump b1
b1:
  v4: u64 = call f1 g1 (v3)
  dead s2
  dead s1
  dead s0
  return v4
}}
fn f1 = n1 g1 {{
  addr a0 = v0 field 0 : ptr p0
  addr a1 = v0 field 1 : ptr p0
  addr a2 = v1 : u64
  addr a3 = v2 : u64
b0(v0: ptr p1):
  address a0
  v1: ptr p0 = read a0
  address a1
  v2: ptr p0 = read a1
  address a2
  address a3
  v3: u64 = call f2 g2 (&a2, &a3)
  return v3
}}
fn f2 = n2 g2 {{
  addr a0 = v0 : u64
  addr a1 = v1 : u64
b0(v0: ptr p0, v1: ptr p0):
  address a0
  address a1
  v2: u64 = const 7
  store a0, v2
  v3: u64 = read a1
  return v3
}}
"#
        )
    };
    let view = |second: &str| {
        format!(
            r#"core v1
type t0 = own "p@0/m/List" {{ items: seq u64 }}
type t1 = scoped "p@0/m/Pair" {{ v: view seq u64, p: ptr p0 }}
pointee p0 = place t0
pointee p1 = place t1
sig g0 = (&mut t0, &mut t0) -> ()
sig g1 = (borrow view p1) -> ()
sig g2 = (&mut t0, &view t0) -> ()
inst n0 = p@0/m/fill [] []
inst n1 = p@0/m/body [] []
inst n2 = p@0/m/touch [] []
fn f0 = n0 g0 {{
  slot s0 = t1
  addr a0 = v0 : t0
  addr a1 = v1 : t0
  addr a2 = s0 : t1
  addr a3 = a2 field 0 : t0
  addr a4 = a2 field 1 : ptr p0
b0(v0: ptr p0, v1: ptr p0):
  live s0
  address a0
  address a1
  address a2
  address a3
  copy a3, a0, whole lend
  v2: ptr p0 = pointer {second}
  address a4
  store a4, v2
  v3: ptr p1 = pointer a2
  jump b1
b1:
  call f1 g1 (v3)
  dead s0
  return
}}
fn f1 = n1 g1 {{
  addr a0 = v0 field 1 : ptr p0
  addr a1 = v1 : t0
  addr a2 = v0 field 0 : t0
b0(v0: ptr p1):
  address a0
  v1: ptr p0 = read a0
  address a1
  address a2
  call f2 g2 (&a1, &a2)
  return
}}
fn f2 = n2 g2 extern
"#
        )
    };
    let one_hop = |first_field: &str, second: &str| {
        format!(
            r#"core v1
type t0 = own "p@0/m/List" {{ items: seq u64 }}
type t1 = scoped "p@0/m/Span" {{ data: view seq u64 }}
type t2 = scoped "p@0/m/Env" {{ list: {first_field}, span: view ptr p1 }}
pointee p0 = place t0
pointee p1 = place t1
pointee p2 = place t2
sig g0 = (&mut t0, &mut t0) -> ()
sig g1 = (&view t2) -> ()
inst n0 = p@0/m/fill [] []
inst n1 = p@0/m/use_env [] []
fn f0 = n0 g0 {{
  slot s0 = t1
  slot s1 = t2
  addr a0 = v0 : t0
  addr a1 = v1 : t0
  addr a2 = s0 : t1
  addr a3 = s1 : t2
  addr a4 = a3 field 0 : ptr p0
  addr a5 = a3 field 1 : ptr p1
b0(v0: ptr p0, v1: ptr p0):
  live s0
  live s1
  address a0
  address a1
  address a2
  v2: u64 = const 0
  carrier a2 slice a0, v2, v2
  v3: ptr p0 = pointer {second}
  v4: ptr p1 = pointer a2
  address a3
  address a4
  address a5
  store a4, v3
  store a5, v4
  jump b1
b1:
  call f1 g1 (&a3)
  dead s1
  dead s0
  return
}}
fn f1 = n1 g1 extern
"#
        )
    };
    let budget = crate::decode::DecodeBudget::built();
    let refusal =
        |name: &str, text: &str| match wf::module_with_budget(&load(name, text), &budget.debit()) {
            Ok(()) => Ok(()),
            Err(wf::Error::Own(r)) => Err((r.kind, r.block, r.to_string().starts_with("f0: "))),
            Err(e) => panic!("{name}: {e}"),
        };
    let refused = Err((wf::RefusalKind::MutOverlapsArgument, Some(1), true));
    assert_eq!(
        [words, view].map(|module| (
            refusal("apart", &module("a1")),
            refusal("one", &module("a0"))
        )),
        [(Ok(()), refused), (Ok(()), refused)]
    );
    assert_eq!(refusal("ro_overlap", &one_hop("view ptr p0", "a0")), Ok(()));
    assert_eq!(
        refusal("mut_one_hop_apart", &one_hop("borrow mut p0", "a1")),
        Ok(())
    );
    assert_eq!(
        refusal("mut_one_hop_overlap", &one_hop("borrow mut p0", "a0")),
        refused
    );
}

#[test]
pub(super) fn a_mut_argument_cannot_overlap_a_view_in_another_arguments_row() {
    let slice_probe = |src: &str| {
        format!(
            r#"core v1
type t0 = own "p@0/m/List" {{ items: seq u64 }}
type t1 = scoped "p@0/m/Span" {{ data: view seq u64 }}
pointee p0 = place t0
sig g0 = (&mut t0, &mut t0) -> ()
sig g1 = (&mut t0, &view t1) -> ()
inst n0 = p@0/m/caller [] []
inst n1 = p@0/m/callee [] []
fn f0 = n0 g0 {{
  slot s0 = t1
  addr a0 = v0 : t0
  addr a1 = v1 : t0
  addr a2 = s0 : t1
b0(v0: ptr p0, v1: ptr p0):
  live s0
  address a0
  address a1
  address a2
  v2: u64 = const 0
  carrier a2 slice {src}, v2, v2
  call f1 g1 (&a0, &a2)
  dead s0
  return
}}
fn f1 = n1 g1 extern
"#
        )
    };
    let lend_probe = |src: &str| {
        format!(
            r#"core v1
type t0 = own "p@0/m/List" {{ items: seq u64 }}
type t1 = scoped "p@0/m/Span" {{ data: view seq u64 }}
pointee p0 = place t0
sig g0 = (&mut t0, &mut t0) -> ()
sig g1 = (&mut t0, &view t1) -> ()
inst n0 = p@0/m/caller [] []
inst n1 = p@0/m/callee [] []
fn f0 = n0 g0 {{
  slot s0 = t1
  addr a0 = v0 : t0
  addr a1 = v1 : t0
  addr a2 = s0 : t1
  addr a3 = a2 field 0 : t0
b0(v0: ptr p0, v1: ptr p0):
  live s0
  address a0
  address a1
  address a2
  address a3
  copy a3, {src}, whole lend
  call f1 g1 (&a0, &a2)
  dead s0
  return
}}
fn f1 = n1 g1 extern
"#
        )
    };
    let budget = crate::decode::DecodeBudget::built();
    let refusal =
        |name: &str, text: &str| match wf::module_with_budget(&load(name, text), &budget.debit()) {
            Ok(()) => Ok(()),
            Err(wf::Error::Own(r)) => Err((r.kind, r.block)),
            Err(e) => panic!("{name}: {e}"),
        };
    assert_eq!(refusal("slice_apart", &slice_probe("a1")), Ok(()));
    assert_eq!(
        refusal("slice_overlap", &slice_probe("a0")),
        Err((wf::RefusalKind::MutOverlapsArgument, None))
    );
    assert_eq!(refusal("lend_apart", &lend_probe("a1")), Ok(()));
    assert_eq!(
        refusal("lend_overlap", &lend_probe("a0")),
        Err((wf::RefusalKind::MutOverlapsArgument, None))
    );
}
