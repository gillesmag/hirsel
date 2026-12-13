use super::*;

#[test]
pub(super) fn ownership_refuses_to_drop_a_copy_of_a_view_payload() {
    let source = r#"core v1
type t0 = resource "p@0/m/Resource" { id: u64 }
type t1 = own "p@0/m/Inner" { resource: t0 }
type t2 = own "p@0/m/Holder" { inner: t1 }
type t3 = own "p@0/m/Optional" | None { } | Some { holder: t2 }
sig g0 = (&view t3) -> ()
sig g1 = () -> ()
inst n0 = p@0/m/consume [] []
inst n1 = p@0/m/work [] []
fn f0 = n0 g0 {
  slot s0 = t2
  slot s1 = bool
  addr a0 = v0 : t3
  addr a1 = a0 case 1 0 : t2
  addr a2 = v3 : t2
  addr a3 = s0 : t2
  addr a4 = s1 : bool
  addr a5 = v6 : t2
b0(v0: ptr(place t3)):
  address a0
  v1: u32 = case a0
  v7: u32 = const 1
  v2: bool = eq v1, v7
  branch v2, b1, b3
b1:
  address a1
  v3: ptr(place t2) = pointer a1
  address a2
  live s0
  address a3
  v4: u64 = held_size t2
  copy a3, a2, whole lend
  live s1
  address a4
  v5: bool = const true
  store a4, v5
  v6: ptr(place t2) = pointer a3
  address a5
  call f1 g1 () fail b2
  drop a5 t2
  jump b3
b2:
  drop a5 t2
  propagate
b3:
  return
}
fn f1 = n1 g1 extern
"#;
    for (other_drop, block) in [
        ("b2:\n  drop a5 t2\n", "b1"),
        ("  drop a5 t2\n  jump b3\n", "b2"),
    ] {
        let text = source.replacen(other_drop, &other_drop.replace("  drop a5 t2\n", ""), 1);
        assert_ne!(text, source);
        let module = load("view_payload_copy", &text);
        let error = wf::module(&module).expect_err("the drop would clean up the view's resource");
        assert!(
            error.contains(&format!("{block}: a5: drops a view-derived place")),
            "{error}"
        );
    }

    let module = load("view_payload_copy", source);
    let error = wf::module(&module).expect_err("the projected body drops a view-derived place");
    assert!(error.contains("drops a view-derived place"), "{error}");
}

#[test]
pub(super) fn ownership_refuses_to_drop_a_view_parameters_place() {
    let body = |loan: &str| {
        format!(
            r#"core v1
type t0 = resource "p@0/m/R" drop f1 {{ id: u64 }}
sig g0 = (&{loan} t0) -> ()
sig g1 = (borrow mut(node t0)) -> ()
inst n0 = p@0/m/f [] []
inst n1 = p@0/m/R [] []
fn f0 = n0 g0 {{
  addr a0 = v0 : t0
  addr a1 = v2 : t0
b0(v0: ptr(place t0)):
  address a0
  v1: ptr(place t0) = pointer a0
  jump b1(v1)
b1(v2: ptr(place t0)):
  address a1
  drop a1 t0
  return
}}
fn f1 = n1 g1 extern
"#
        )
    };
    let err = wf::module(&load("dropped", &body("view"))).unwrap_err();
    assert!(
        err.contains("b1: a1: drops a view parameter's place"),
        "{err}"
    );
    wf::module(&load("taken", &body("take"))).unwrap();
}

#[test]
pub(super) fn a_drop_through_a_join_follows_the_flag_of_the_join_moved_into_it() {
    let body = |clear: &str| {
        format!(
            r#"core v1
type t0 = resource "p@0/m/R" drop f1 {{ id: u64 }}
sig g0 = (u64, borrow mut(place t0)) -> (u64)
sig g1 = (borrow mut(node t0)) -> ()
sig g2 = () -> () dest t0
inst n0 = p@0/m/f [] []
inst n1 = p@0/m/R [] []
inst n2 = p@0/m/mk [] []
fn f0 = n0 g0 {{
  slot s0 = t0
  slot s1 = t0
  slot s2 = t0
  slot s3 = bool
  addr a0 = s0 : t0
  addr a1 = v1 : t0
  addr a2 = s1 : t0
  addr a3 = s2 : t0
  addr a4 = v4 : t0
  addr a5 = v6 : t0
  addr a6 = s3 : bool
b0(v0: u64, v1: ptr(place t0)):
  v8: u64 = const 0
  v2: bool = eq v0, v8
  v7: u64 = held_size t0
  v9: bool = const true
  v10: bool = const false
  address a0
  address a1
  address a2
  address a3
  address a6
  branch v2, b1, b2
b1:
  live s0
  copy a0, a1, whole move
  v3: ptr(place t0) = pointer a0
  jump b3(v3)
b2:
  live s1
  copy a2, a1, whole move
  v5: ptr(place t0) = pointer a2
  jump b3(v5)
b3(v4: ptr(place t0)):
  address a4
  live s3
  store a6, v9
  branch v2, b4, b5
b4:
{clear}  jump b6(v4)
b5:
  live s2
  call f2 g2 (&a3)
  v11: ptr(place t0) = pointer a3
  jump b6(v11)
b6(v6: ptr(place t0)):
  address a5
  drop a5 t0
  v12: bool = read a6
  branch v12, b7, b8
b7:
  drop a4 t0
  jump b8
b8:
  return v0
}}
fn f1 = n1 g1 extern
fn f2 = n2 g2 extern
"#
        )
    };
    wf::module(&load("moved", &body("  store a6, v10\n"))).unwrap();
    let err = wf::module(&load("kept", &body(""))).unwrap_err();
    assert!(err.contains("may be dropped already"), "{err}");
}

#[test]
pub(super) fn a_drop_through_a_join_reads_what_the_join_is_bound_to() {
    let body = |rewrite: &str| {
        format!(
            r#"core v1
type t0 = resource "p@0/m/Resource" {{ id: u64 }}
type t1 = own "p@0/m/Holder" {{ resource: t0 }}
sig g0 = (&view t1, borrow mut(place t1), u64) -> ()
inst n0 = p@0/m/consume [] []
fn f0 = n0 g0 {{
  slot s0 = t1
  slot s1 = t1
  addr a0 = v0 : t1
  addr a1 = v1 : t1
  addr a2 = s0 : t1
  addr a3 = s1 : t1
  addr a4 = v8 : t1
b0(v0: ptr(place t1), v1: ptr(place t1), v2: u64):
  address a0
  address a1
  address a2
  address a3
  v3: u64 = const 0
  v4: bool = eq v2, v3
  v5: u64 = held_size t1
  live s0
  copy a2, a0, whole lend
  branch v4, b1, b2
b1:
{rewrite}  v6: ptr(place t1) = pointer a2
  jump b3(v6)
b2:
  live s1
  copy a3, a1, whole move
  v7: ptr(place t1) = pointer a3
  jump b3(v7)
b3(v8: ptr(place t1)):
  address a4
  drop a4 t1
  return
}}
"#
        )
    };
    let error = wf::module(&load("bound", &body(""))).unwrap_err();
    assert!(
        error.contains("b3: a4: drops a view-derived place"),
        "{error}"
    );
    wf::module(&load("rewritten", &body("  copy a2, a1, whole move\n"))).unwrap();
}

#[test]
pub(super) fn invalidate_respects_join_binding() {
    let body = |use_in_b4: &str, use_in_b5: &str| {
        format!(
            r#"core v1
type t0 = resource "p@0/m/R" drop f1 {{ id: u64 }}
sig g0 = (bool, borrow mut(place t0)) -> (u64)
sig g1 = (borrow mut(node t0)) -> ()
sig g2 = (&view t0) -> () dest view t0 in (0)
sig g3 = () -> () dest t0
inst n0 = p@0/m/f [] []
inst n1 = p@0/m/R [] []
inst n2 = p@0/m/borrow [] []
inst n3 = p@0/m/mk [] []
fn f0 = n0 g0 {{
  slot s0 = t0
  slot s1 = t0
  slot s2 = t0
  slot s3 = bool
  addr a0 = s0 : t0
  addr a1 = v1 : t0
  addr a2 = s1 : t0
  addr a3 = s2 : t0
  addr a4 = v4 : t0
  addr a5 = s3 : bool
b0(v0: bool, v1: ptr(place t0)):
  v2: u64 = const 0
  live s0
  address a0
  address a1
  copy a0, a1, whole move
  live s1
  address a2
  call f2 g2 (&a2, &a0)
  live s2
  address a3
  call f3 g3 (&a3)
  live s3
  address a5
  branch v0, b1, b2
b1:
  v6: bool = const true
  store a5, v6
  v3: ptr(place t0) = pointer a2
  jump b3(v3)
b2:
  v7: bool = const false
  store a5, v7
  v5: ptr(place t0) = pointer a3
  jump b3(v5)
b3(v4: ptr(place t0)):
  address a4
  v8: bool = read a5
  branch v8, b4, b5
b4:
{use_in_b4}  drop a2 t0
  return v2
b5:
  drop a0 t0
{use_in_b5}  return v2
}}
fn f1 = n1 g1 extern
fn f2 = n2 g2 extern
fn f3 = n3 g3 extern
"#
        )
    };
    let ok = load(
        "invalidate_unbound_join",
        &body("", "  copy a1, a4, whole move\n"),
    );
    wf::module(&ok).expect("invalidating s1 must not drop *v4 when flag proves *v4 is s2");
    let bad = load(
        "invalidate_bound_join",
        &body("  drop a0 t0\n  copy a1, a4, whole move\n", ""),
    );
    let err = wf::module(&bad).unwrap_err();
    assert!(err.contains("*v4 is used where it may be dropped"), "{err}");
}
