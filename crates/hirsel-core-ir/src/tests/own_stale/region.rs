use super::*;

#[test]
pub(in crate::tests) fn a_region_allocation_keeps_its_region_when_published() {
    for freeze in [false, true] {
        let result = if freeze { "t1" } else { "t0" };
        let install = if freeze {
            "carrier a0 block v4, v3, v3\n  copy a1, a0, whole move"
        } else {
            "carrier a1 block v4, v3, v3"
        };
        let body = |anchor, install: &str| {
            format!(
                r#"core v1
type t0 = scoped "Buffer" {{ data: mut seq u8 }}
type t1 = scoped "View" {{ data: view seq u8 }}
pointee p0 = token region
sig g0 = (borrow view p0, borrow view p0) -> () dest {result}{anchor}
inst n0 = app@1/main/publish [] []
fn f0 = n0 g0 {{
  slot s0 = t0
  addr a0 = s0 : t0
  addr a1 = v0 : {result}
b0(v0: ptr(place {result}), v1: ptr(token region), v2: ptr(token region)):
  live s0
  address a0
  address a1
  v3: u64 = const 8
  v4: ptr(storage seq u8), v5: u64, v6: u64 = alloc region v3 align 8 charge v3 in v1
  v7: ptr(storage seq u8) = const 0x0
  v8: bool = ne v4, v7
  branch v8, b1, b2
b1:
  {install}
  dead s0
  return
b2:
  carrier a1 empty
  dead s0
  return
}}
"#
            )
        };
        assert_eq!(
            refusal("anchored", &body(" keep (result from region 0)", install)),
            Ok(())
        );
        let replaced = if freeze {
            "carrier a0 block v4, v3, v3\n  carrier a0 empty\n  copy a1, a0, whole move"
        } else {
            "carrier a1 block v4, v3, v3\n  carrier a1 empty"
        };
        assert_eq!(refusal("replaced", &body("", replaced)), Ok(()));
        for anchor in ["", " keep (result from region 1)"] {
            assert_eq!(
                refusal("wrong_region", &body(anchor, install)),
                Err((RefusalKind::BorrowEscape, Some(1)))
            );
        }
    }
}

#[test]
pub(in crate::tests) fn moving_a_buffer_from_a_mut_parameter_requires_a_refill() {
    let source = |refill| {
        format!(
            r#"core v1
type t0 = scoped "Buffer" {{ data: mut seq u8 }}
sig g0 = (&mut t0) -> ()
inst n0 = app@1/main/move [] []
fn f0 = n0 g0 {{
  slot s0 = t0
  addr a0 = v0 : t0
  addr a1 = s0 : t0
b0(v0: ptr(place t0)):
  live s0
  address a0
  address a1
  copy a1, a0, whole move
  {refill}
  dead s0
  return
}}
"#
        )
    };
    assert_eq!(
        refusal("hole", &source("")),
        Err((RefusalKind::UseDropped, Some(0)))
    );
    assert_eq!(refusal("refilled", &source("carrier a0 empty")), Ok(()));
}

#[test]
pub(in crate::tests) fn a_failed_call_may_leave_a_region_hold_in_its_mut_argument() {
    let source = |on_failure| {
        format!(
            r#"core v1
type t0 = scoped "Buffer" {{ data: mut seq u8 }}
pointee p0 = token region
sig g0 = (&mut t0, borrow view p0) -> ()
sig g1 = (&mut t0, borrow view p0) -> () keep (0 from region 1)
inst n0 = app@1/main/caller [] []
inst n1 = app@1/main/fill [] []
fn f0 = n0 g0 {{
  addr a0 = v0 : t0
b0(v0: ptr(place t0), v1: ptr p0):
  address a0
  call f1 g1 (&a0, v1) fail b1
  carrier a0 empty
  return
b1:
  {on_failure}
  propagate
}}
fn f1 = n1 g1 extern
"#
        )
    };
    assert_eq!(
        refusal("mut_failure", &source("")),
        Err((RefusalKind::BorrowEscape, Some(1)))
    );
    assert_eq!(
        refusal("mut_failure_cleared", &source("carrier a0 empty")),
        Ok(())
    );
}

fn buffer_publication(transfer: &str, refill: &str, input: &str) -> String {
    format!(
        r#"core v1
type t0 = scoped "Buffer" {{ data: mut seq u8 }}
type t1 = scoped "View" {{ data: view seq u8 }}
sig g0 = (&mut t0, borrow view(token region)) -> () dest t1 keep (result from region 1{input})
inst n0 = app@1/main/publish [] []
fn f0 = n0 g0 {{
  addr a0 = v0 : t1
  addr a1 = v1 : t0
b0(v0: ptr(place t1), v1: ptr(place t0), v2: ptr(token region)):
  address a0
  address a1
  copy a0, a1, whole {transfer}
  {refill}
  return
}}
"#
    )
}
#[test]
pub(in crate::tests) fn a_region_anchor_does_not_publish_a_whole_lend() {
    let input = ", input 0 from region 1";
    assert_eq!(
        refusal("whole_lend", &buffer_publication("lend", "", input)),
        Err((RefusalKind::BorrowEscape, Some(0)))
    );
    assert_eq!(
        refusal(
            "frozen",
            &buffer_publication("move", "carrier a1 empty", input)
        ),
        Ok(())
    );
}

#[test]
pub(in crate::tests) fn refilling_the_result_removes_its_holder_dependency() {
    assert_eq!(
        refusal(
            "replaced_lend",
            &buffer_publication("lend", "carrier a0 empty", "")
        ),
        Ok(())
    );
}

#[test]
pub(in crate::tests) fn a_mut_call_may_preserve_the_callers_region_hold() {
    let source = |anchor: &str| {
        format!(
            r#"core v1
type t0 = scoped "Buffer" {{ data: mut seq u8 }}
pointee p0 = token region
sig g0 = (&mut t0, borrow view p0, u64) -> (){anchor}
sig g1 = (&mut t0, borrow view p0) -> () keep (0 from region 1)
sig g2 = (&mut t0) -> ()
inst n0 = app@1/main/caller [] []
inst n1 = app@1/main/fill [] []
inst n2 = app@1/main/maybe_change [] []
fn f0 = n0 g0 {{
  addr a0 = v0 : t0
b0(v0: ptr(place t0), v1: ptr p0, v2: u64):
  address a0
  call f1 g1 (&a0, v1)
  call f2 g2 (&a0)
  return
}}
fn f1 = n1 g1 extern
fn f2 = n2 g2 extern
"#
        )
    };
    assert_eq!(
        refusal("mut_call", &source("")),
        Err((RefusalKind::BorrowEscape, Some(0)))
    );
    assert_eq!(
        refusal("anchored_mut_call", &source(" keep (0 from region 1)")),
        Ok(())
    );
}

#[test]
pub(in crate::tests) fn retagging_preserves_only_the_selected_payloads_region_hold() {
    let source = |tag| {
        format!(
            r#"core v1
type t0 = scoped "Buffer" {{ data: mut seq u8 }}
type t1 = scoped "Maybe" | None {{ }} | Some {{ data: t0 }}
pointee p0 = token region
sig g0 = (borrow view p0) -> () dest t1
sig g1 = (borrow view p0) -> () dest t0 keep (result from region 0)
inst n0 = app@1/main/caller [] []
inst n1 = app@1/main/fill [] []
fn f0 = n0 g0 {{
  addr a0 = v0 : t1
  addr a1 = v0 case 1 0 : t0
b0(v0: ptr(place t1), v1: ptr p0):
  address a0
  set_case a0, 1
  address a1
  call f1 g1 (&a1, v1)
  set_case a0, {tag}
  return
}}
fn f1 = n1 g1 extern
"#
        )
    };
    assert_eq!(
        refusal("same_case_region", &source(1)),
        Err((RefusalKind::BorrowEscape, Some(0)))
    );
    assert_eq!(refusal("cleared_case_region", &source(0)), Ok(()));
}

/// An error payload reaches the callee's region only through region data
/// (MEM-2): scalars, and owned blocks of them such as a `String` label, never
/// do, so propagating that error after the region closes is accepted. A
/// payload whose owned block holds a region locator still keeps the region.
#[test]
pub(in crate::tests) fn copying_a_region_free_result_payload_does_not_keep_its_siblings_region() {
    const SCALAR: &str = r#"own "Error" | Overflow { } | Syntax { index: u64 }"#;
    const LABEL: &str = r#"own "Error" { status: u8, label: seq u8 }"#;
    const TOKENS: &str = r#"own "Error" { tokens: seq t3 }"#;
    let source = |error: &str, case, payload| {
        format!(
            r#"core v1
type t0 = scoped "View" {{ data: view seq u8 }}
type t1 = {error}
type t2 = scoped "Result" | Ok {{ value: t0 }} | Error {{ error: t1 }}
type t3 = own "Token" {{ text: locator text }}
pointee p0 = token region
sig g0 = () -> () dest {payload}
sig g1 = (borrow view p0) -> () dest t2 keep (result from region 0)
inst n0 = app@1/main/caller [] []
inst n1 = app@1/main/parse [] []
fn f0 = n0 g0 {{
  slot s0 = t2
  addr a0 = v0 : {payload}
  addr a1 = s0 : t2
  addr a2 = a1 case {case} 0 : {payload}
b0(v0: ptr(place {payload})):
  live s0
  address a1
  v1: ptr p0 = region_open
  call f1 g1 (&a1, v1)
  v2: u32 = case a1
  v3: u32 = const {case}
  v4: bool = eq v2, v3
  branch v4, b1, b2
b1:
  address a0
  address a2
  copy a0, a2, whole move
  region_close v1
  return
b2:
  region_close v1
  raise bounds
}}
fn f1 = n1 g1 extern
"#
        )
    };
    assert_eq!(
        refusal("return_scalar_error", &source(SCALAR, 1, "t1")),
        Ok(())
    );
    assert_eq!(
        refusal("return_labelled_error", &source(LABEL, 1, "t1")),
        Ok(())
    );
    assert_eq!(
        refusal("return_token_error", &source(TOKENS, 1, "t1")),
        Err((RefusalKind::StaleBorrow, Some(1)))
    );
    assert_eq!(
        refusal("return_closed_region", &source(SCALAR, 0, "t0")),
        Err((RefusalKind::StaleBorrow, Some(1)))
    );
}

#[test]
pub(in crate::tests) fn a_buffer_transfers_its_storage_and_keeps_its_region() {
    let source = |dst, work: &str| {
        format!(
            r#"core v1
type t0 = scoped "Buffer" {{ data: mut seq u8 }}
type t1 = scoped "View" {{ data: view seq u8 }}
inst n0 = app@1/main/use_buffer [] []
sig g0 = () -> ()
fn f0 = n0 g0 {{
  slot s0 = t0
  slot s1 = {dst}
  addr a0 = s0 : t0
  addr a1 = s1 : {dst}
  addr a2 = a0 field 0 seq len : u64
  addr a3 = a1 field 0 seq len : u64
b0:
  live s0
  live s1
  v0: u64 = const 8
  v1: ptr(token region) = region_open
  v2: ptr(storage seq u8), v3: u64, v4: u64 = alloc region v0 align 8 charge v0 in v1
  v5: ptr(storage seq u8) = const 0x0
  v6: bool = ne v2, v5
  branch v6, b1, b2
b1:
  address a0
  address a1
  carrier a0 block v2, v0, v0
  {work}
  dead s0
  dead s1
  return
b2:
  region_close v1
  dead s0
  dead s1
  return
}}
"#
        )
    };
    let freeze = "copy a1, a0, whole move";
    let len = "address a3\n  v7: u64 = read a3";
    for dst in ["t0", "t1"] {
        let install = "carrier a1 block v2, v0, v0\n  region_close v1";
        let expected = if dst == "t0" {
            RefusalKind::DoubleConsume
        } else {
            RefusalKind::UseAfterConsume
        };
        assert_eq!(
            refusal("second_install", &source(dst, install)),
            Err((expected, Some(1)))
        );
        assert_eq!(
            refusal(
                "new_holder",
                &source(dst, &format!("{freeze}\n  {len}\n  region_close v1"))
            ),
            Ok(())
        );
        assert_eq!(
            refusal(
                "closed",
                &source(dst, &format!("{freeze}\n  region_close v1\n  {len}"))
            ),
            Err((RefusalKind::StaleBorrow, Some(1)))
        );
        assert_eq!(
            refusal(
                "moved",
                &source(
                    dst,
                    &format!("{freeze}\n  address a2\n  v7: u64 = read a2\n  region_close v1")
                )
            ),
            Err((RefusalKind::UseDropped, Some(1)))
        );
    }
    assert!(matches!(
        refusal(
            "plain",
            &source("t0", "copy a1, a0, whole\n  region_close v1")
        ),
        Err((RefusalKind::OwningCopy, _))
    ));
}

#[test]
pub(in crate::tests) fn forwarding_a_spilled_region_requires_its_actual_anchor() {
    let source = |replacement: &str, anchor: usize| {
        format!(
            r#"core v1
type t0 = scoped "Buffer" {{ data: mut seq u8 }}
pointee p0 = token region
sig g0 = (borrow view p0, borrow view p0) -> () dest t0 keep (result from region {anchor})
sig g1 = (borrow view p0) -> () dest t0 keep (result from region 0)
inst n0 = app@1/main/forward [] []
inst n1 = app@1/main/fill [] []
fn f0 = n0 g0 {{
  slot s0 = ptr p0
  addr a0 = s0 : ptr p0
  addr a1 = v0 : t0
b0(v0: ptr(place t0), v1: ptr p0, v2: ptr p0):
  live s0
  address a0
  store a0, v1
  {replacement}
  v3: ptr p0 = read a0
  address a1
  call f1 g1 (&a1, v3)
  dead s0
  return
}}
fn f1 = n1 g1 extern
"#
        )
    };
    for (store, correct) in [("", 0), ("store a0, v2", 1)] {
        assert_eq!(refusal("forward_region", &source(store, correct)), Ok(()));
        assert_eq!(
            refusal("wrong_forwarded_region", &source(store, 1 - correct)),
            Err((RefusalKind::BorrowEscape, Some(0)))
        );
    }
}

#[test]
pub(in crate::tests) fn a_region_result_field_only_publishes_the_declared_hold() {
    let source = |field: usize| {
        format!(
            r#"core v1
type t0 = scoped "Buffer" {{ data: mut seq u8 }}
type t1 = scoped "Pair" {{ left: t0, right: t0 }}
pointee p0 = token region
sig g0 = (borrow view p0) -> () dest t1 keep (result field {field} from region 0)
sig g1 = (borrow view p0) -> () dest t0 keep (result from region 0)
inst n0 = app@1/main/pair [] []
inst n1 = app@1/main/fill [] []
fn f0 = n0 g0 {{
  addr a0 = v0 field 0 : t0
  addr a1 = v0 field 1 : t0
b0(v0: ptr(place t1), v1: ptr p0):
  address a0
  address a1
  call f1 g1 (&a0, v1)
  carrier a1 empty
  return
}}
fn f1 = n1 g1 extern
"#
        )
    };
    assert_eq!(refusal("left_field", &source(0)), Ok(()));
    assert_eq!(
        refusal("wrong_field", &source(1)),
        Err((RefusalKind::BorrowEscape, Some(0)))
    );
}

#[test]
pub(in crate::tests) fn captured_pointer_permissions_follow_the_word_through_a_join() {
    let source = |word| {
        format!(
            r#"core v1
pointee p0 = place u64
type t0 = scoped "Env" {{ slot: {word} p0 }}
sig g0 = (borrow mut(place t0)) -> ()
inst n0 = app@1/main/use_env [] []
fn f0 = n0 g0 {{
  addr a0 = v0 field 0 : ptr p0
  addr a1 = v2 : u64
b0(v0: ptr(place t0)):
  address a0
  v1: ptr p0 = read a0
  jump b1(v1)
b1(v2: ptr p0):
  address a1
  v3: u64 = const 9
  store a1, v3
  return
}}
"#
        )
    };
    assert_eq!(refusal("mut_capture", &source("borrow mut")), Ok(()));
    assert_eq!(
        refusal("view_capture", &source("view ptr")),
        Err((RefusalKind::WriteThroughShared, Some(1)))
    );
}
#[test]
pub(in crate::tests) fn an_unbound_input_buffer_cannot_be_frozen_into_an_unrelated_region() {
    for input in ["&mut t0", "borrow mut(place t0)"] {
        let body = buffer_publication("move", "carrier a1 empty", "").replace("&mut t0", input);
        assert_eq!(
            refusal("unrelated_witness", &body),
            Err((RefusalKind::BorrowEscape, Some(0)))
        );
    }
}

#[test]
pub(in crate::tests) fn forwarding_a_parameter_buffer_requires_its_region_witness() {
    let source = |witness: &str| {
        format!(
            r#"core v1
type t0 = scoped "Buffer" {{ data: mut seq u8 }}
type t1 = scoped "Window" {{ data: view seq u8 }}
pointee p0 = token region
sig g0 = (borrow view p0, borrow view p0) -> ()
sig g1 = (borrow view p0, &mut t0) -> () dest t1 keep (result from region 0, input 1 from region 0)
inst n0 = app@1/main/publish [] []
inst n1 = app@1/main/freeze [] []
fn f0 = n0 g0 {{
  slot s0 = t0
  slot s1 = t1
  addr a0 = s0 : t0
  addr a1 = s1 : t1
b0(v0: ptr p0, v1: ptr p0):
  live s0
  live s1
  address a0
  address a1
  v2: u64 = const 8
  v3: ptr(storage seq u8), v4: u64, v5: u64 = alloc region v2 align 8 charge v2 in v0
  v6: ptr(storage seq u8) = const 0x0
  v7: bool = ne v3, v6
  branch v7, b1, b2
b1:
  carrier a0 block v3, v2, v2
  call f1 g1 (&a1, {witness}, &a0)
  dead s1
  dead s0
  return
b2:
  carrier a1 empty
  dead s1
  dead s0
  return
}}
fn f1 = n1 g1 {{
  addr a0 = v2 : t0
  addr a1 = v0 : t1
b0(v0: ptr(place t1), v1: ptr p0, v2: ptr(place t0)):
  address a0
  address a1
  copy a1, a0, whole move
  carrier a0 empty
  return
}}
"#
        )
    };
    let writer = include_str!("writer_region.core");
    assert_eq!(refusal("frame_actual_region", writer), Ok(()));
    let wrong = writer.replace("(&a1, &a4, v0)", "(&a1, &a4, v1)");
    assert_eq!(
        refusal("frame_other_region", &wrong),
        Err((RefusalKind::BorrowEscape, Some(1)))
    );
    let missing = writer.replace(", input 0 from region 1", "");
    assert_eq!(
        refusal("frame_unbound_region", &missing),
        Err((RefusalKind::BorrowEscape, Some(0)))
    );
    assert_eq!(refusal("actual_region", &source("v0")), Ok(()));
    assert_eq!(
        refusal("other_region", &source("v1")),
        Err((RefusalKind::BorrowEscape, Some(1)))
    );
}

#[test]
pub(in crate::tests) fn copying_a_nested_locator_requires_its_region_at_exit() {
    let source = |anchor: &str| {
        format!(
            r#"core v1
type t0 = own "TextValue" {{ text: locator text }}
type t1 = own "Maybe" | None {{ }} | Some {{ value: t0 }}
type t2 = own "Wrapper" {{ inner: t1 }}
pointee p0 = token region
sig g0 = (&mut t2, borrow view p0, borrow view p0) -> () dest t2 keep ({anchor}input 0 from region 1)
inst n0 = app@1/main/forward [] []
fn f0 = n0 g0 {{
  slot s0 = t2
  addr a0 = v0 : t2
  addr a1 = v1 : t2
  addr a2 = s0 : t2
b0(v0: ptr(place t2), v1: ptr(place t2), v2: ptr p0, v3: ptr p0):
  live s0
  address a0
  address a1
  address a2
  copy a2, a1, whole
  copy a0, a2, whole
  dead s0
  return
}}
"#
        )
    };
    assert_eq!(
        refusal("anchored_locator", &source("result from region 1, ")),
        Ok(())
    );
    for anchor in ["", "result from region 2, "] {
        assert_eq!(
            refusal("unanchored_locator", &source(anchor)),
            Err((RefusalKind::BorrowEscape, Some(0)))
        );
    }
}
