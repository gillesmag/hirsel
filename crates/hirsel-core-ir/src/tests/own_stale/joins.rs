use super::*;

#[test]
pub(in crate::tests) fn joined_slice_hold_in_loop_checks_only_the_active_arm() {
    let body = |before_join_slice: &str, before_read: &str, after_read: &str| {
        format!(
            r#"core v1
type t0 = own "core@1/core/List[u8]" {{ items: seq u8 }}
pointee p0 = place t0
sig g0 = () -> () dest t0
sig g1 = (&view t0) -> ()
sig g2 = (bool) -> ()
inst n0 = app@1/main/next_row [] []
inst n1 = app@1/main/use_view [] []
inst n2 = app@1/main/loop_slice [] []
fn f0 = n0 g0 extern
fn f1 = n1 g1 extern
fn f2 = n2 g2 {{
  slot s0 = t0
  slot s1 = t0
  addr a0 = s0 : t0
  addr a1 = s0 field 0 seq len : u64
  addr a2 = s1 : t0
  addr a3 = v6 : t0
b0(v0: bool):
  jump b1
b1:
  live s0
  address a0
  call f0 g0 (&a0)
  branch v0, b2, b4
b2:
  v1: u64 = const 0
  address a1
  v2: u64 = read a1
  v3: bool = le v1, v2
  branch v3, b3, b6
b3:
  live s1
  address a2
  carrier a2 slice a0, v1, v2
  v4: ptr p0 = pointer a2
{before_join_slice}  jump b5(v4)
b4:
  v5: ptr p0 = pointer a0
  jump b5(v5)
b5(v6: ptr p0):
{before_read}  address a3
  call f1 g1 (&a3)
{after_read}  jump b1
b6:
  drop a0 t0
  return
}}
"#
        )
    };
    assert_eq!(
        refusal("valid_loop_join", &body("", "", "  drop a0 t0\n")),
        Ok(())
    );
    assert_eq!(
        refusal("dropped_before_join", &body("  drop a0 t0\n", "", "")),
        Err((RefusalKind::StaleBorrow, Some(5)))
    );
    assert_eq!(
        refusal("dropped_after_join", &body("", "  drop a0 t0\n", "")),
        Err((RefusalKind::UseDropped, Some(5)))
    );
}

#[test]
pub(in crate::tests) fn joined_two_slice_arms_in_loop_preserve_soundness() {
    let body = |drop_before_read: &str, drop_after_read: &str| {
        format!(
            r#"core v1
type t0 = own "core@1/core/List[u8]" {{ items: seq u8 }}
pointee p0 = place t0
sig g0 = () -> () dest t0
sig g1 = (bool) -> ()
inst n0 = app@1/main/next_buf [] []
inst n1 = app@1/main/two_slices [] []
fn f0 = n0 g0 extern
fn f1 = n1 g1 {{
  slot s0 = t0
  slot s1 = t0
  slot s2 = t0
  slot s3 = t0
  addr a0 = s0 : t0
  addr a1 = s1 : t0
  addr a2 = s0 field 0 seq len : u64
  addr a3 = s1 field 0 seq len : u64
  addr a4 = s2 : t0
  addr a5 = s3 : t0
  addr a6 = v8 : t0
  addr a7 = a6 field 0 seq len : u64
b0(v0: bool):
  jump b1
b1:
  live s0
  live s1
  address a0
  address a1
  call f0 g0 (&a0)
  call f0 g0 (&a1)
  v1: u64 = const 0
  branch v0, b2, b4
b2:
  address a2
  v2: u64 = read a2
  v3: bool = le v1, v2
  branch v3, b3, b7
b3:
  live s2
  address a4
  carrier a4 slice a0, v1, v2
  v4: ptr p0 = pointer a4
  jump b6(v4)
b4:
  address a3
  v5: u64 = read a3
  v6: bool = le v1, v5
  branch v6, b5, b7
b5:
  live s3
  address a5
  carrier a5 slice a1, v1, v5
  v7: ptr p0 = pointer a5
  jump b6(v7)
b6(v8: ptr p0):
{drop_before_read}  address a6
  address a7
  v9: u64 = read a7
{drop_after_read}  jump b1
b7:
  drop a1 t0
  drop a0 t0
  return
}}
"#
        )
    };
    assert_eq!(
        refusal(
            "valid_two_slices",
            &body("", "  drop a1 t0\n  drop a0 t0\n")
        ),
        Ok(())
    );
    assert_eq!(
        refusal(
            "stale_first_slice",
            &body("  drop a0 t0\n", "  drop a1 t0\n")
        ),
        Err((RefusalKind::StaleBorrow, Some(6)))
    );
}

#[test]
pub(in crate::tests) fn joined_pointer_armed_after_join_still_detects_stale_borrow() {
    let source = r#"core v1
type t0 = own "core@1/core/List[u8]" { items: seq u8 }
pointee p0 = place t0
sig g0 = () -> () dest t0
sig g1 = (bool) -> ()
inst n0 = app@1/main/next_buf [] []
inst n1 = app@1/main/arm_after_join [] []
fn f0 = n0 g0 extern
fn f1 = n1 g1 {
  slot s0 = t0
  slot s1 = t0
  slot s2 = t0
  addr a0 = s0 : t0
  addr a1 = s1 : t0
  addr a2 = s2 : t0
  addr a3 = s0 field 0 seq len : u64
  addr a4 = v3 : t0
  addr a5 = a4 field 0 seq len : u64
b0(v0: bool):
  live s0
  live s1
  live s2
  address a0
  address a1
  address a2
  call f0 g0 (&a0)
  call f0 g0 (&a2)
  branch v0, b1, b2
b1:
  v1: ptr p0 = pointer a1
  jump b3(v1)
b2:
  v2: ptr p0 = pointer a2
  jump b3(v2)
b3(v3: ptr p0):
  v4: u64 = const 0
  address a3
  v5: u64 = read a3
  v6: bool = le v4, v5
  branch v6, b4, b5
b4:
  carrier a1 slice a0, v4, v5
  drop a0 t0
  address a4
  address a5
  v7: u64 = read a5
  drop a2 t0
  return
b5:
  drop a2 t0
  drop a0 t0
  return
}
"#;
    assert_eq!(
        refusal("armed_after_join", source),
        Err((RefusalKind::StaleBorrow, Some(4)))
    );
}

#[test]
pub(in crate::tests) fn view_capture_stops_at_box_holder_barrier_but_keeps_other_writes_refused() {
    let cell_ok = r#"core v1
type t0 = own "Payload" { x: u64 }
type t1 = own "Cell" { node: box t0 }
pointee p0 = place t1
pointee p1 = node box t0
pointee p2 = place t0
type t2 = scoped "Env" { c0: view ptr p0 }
sig g0 = (borrow view(place t2), u64) -> ()
sig g1 = (borrow mut p2) -> ()
inst n0 = app@1/main/cell_in_view_closure [] []
inst n1 = app@1/main/touch_payload [] []
fn f0 = n0 g0 {
  addr a0 = v0 field 0 : ptr p0
  addr a1 = v2 : t1
  addr a2 = v3 field 0 : ptr p1
  addr a3 = v4 : t0
  addr a4 = v5 field 0 : u64
b0(v0: ptr(place t2), v1: u64):
  address a0
  v2: ptr p0 = read a0
  address a1
  v3: ptr p0 = pointer a1
  address a2
  v4: ptr p1 = read a2
  address a3
  v5: ptr p2 = pointer a3
  address a4
  store a4, v1
  call f1 g1 (v5)
  return
}
fn f1 = n1 g1 extern
"#;
    assert_eq!(refusal("cell_in_view_closure", cell_ok), Ok(()));

    let write_cell_header = r#"core v1
type t0 = own "Payload" { x: u64 }
type t1 = own "Cell" { node: box t0 }
pointee p0 = place t1
pointee p1 = node box t0
type t2 = scoped "Env" { c0: view ptr p0 }
sig g0 = (borrow view(place t2), own p1) -> ()
inst n0 = app@1/main/write_cell_header [] []
fn f0 = n0 g0 {
  addr a0 = v0 field 0 : ptr p0
  addr a1 = v2 field 0 : ptr p1
b0(v0: ptr(place t2), v1: ptr p1):
  address a0
  v2: ptr p0 = read a0
  address a1
  store a1, v1
  return
}
"#;
    assert_eq!(
        refusal("write_cell_header", write_cell_header),
        Err((RefusalKind::WriteThroughShared, Some(0)))
    );

    let spill_and_mut_call = r#"core v1
type t0 = own "Item" { x: u64 }
pointee p0 = place t0
type t1 = scoped "Env" { c0: view ptr p0 }
sig g0 = (borrow view(place t1)) -> ()
sig g1 = (borrow mut p0) -> ()
inst n0 = app@1/main/spill_view_capture [] []
inst n1 = app@1/main/mutate_item [] []
fn f0 = n0 g0 {
  slot s0 = ptr p0
  addr a0 = v0 field 0 : ptr p0
  addr a1 = s0 : ptr p0
b0(v0: ptr(place t1)):
  live s0
  address a0
  v1: ptr p0 = read a0
  address a1
  store a1, v1
  v2: ptr p0 = read a1
  call f1 g1 (v2)
  dead s0
  return
}
fn f1 = n1 g1 extern
"#;
    assert_eq!(
        refusal("spill_view_capture", spill_and_mut_call),
        Err((RefusalKind::WriteThroughShared, None))
    );

    let write_seq_element = r#"core v1
type t0 = own "List" { items: seq u64 }
pointee p0 = place t0
pointee p1 = place u64
type t1 = scoped "Env" { c0: view ptr p0 }
sig g0 = (borrow view(place t1), u64) -> ()
inst n0 = app@1/main/write_seq_element [] []
fn f0 = n0 g0 {
  addr a0 = v0 field 0 : ptr p0
  addr a1 = v2 field 0 seq len : u64
  addr a2 = v2 field 0 deref index v3 : u64
  addr a3 = v6 : u64
b0(v0: ptr(place t1), v1: u64):
  address a0
  v2: ptr p0 = read a0
  v3: u64 = const 0
  address a1
  v4: u64 = read a1
  v5: bool = lt v3, v4
  branch v5, b1, b2
b1:
  address a2
  v6: ptr p1 = pointer a2
  address a3
  store a3, v1
  return
b2:
  return
}
"#;
    assert_eq!(
        refusal("write_seq_element", write_seq_element),
        Err((RefusalKind::WriteThroughShared, Some(1)))
    );
}
