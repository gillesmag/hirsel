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

const BOX: &str = r#"core v1
type t0 = own "app@1/main/Leaf" { x: u64 }
type t1 = own "app@1/main/Holder" { b: box t0 }
pointee p0 = node box t0
inst n0 = app@1/main/f [] []
"#;

#[test]
pub(super) fn a_borrow_of_a_dropped_box_is_stale() {
    let body = |order: &str| {
        format!(
            "{BOX}sig g0 = (&take t1) -> (u64)
fn f0 = n0 g0 {{
  addr a0 = v0 : t1
  addr a1 = v0 field 0 : ptr p0
  addr a2 = v1 field 0 : u64
b0(v0: ptr(place t1)):
  address a0
  address a1
  v1: ptr p0 = read a1
  address a2
{order}  return v2
}}
"
        )
    };
    let (drop, read) = ("  drop a0 t1\n", "  v2: u64 = read a2\n");
    assert_eq!(
        refusal("dropped_box", &body(&format!("{drop}{read}"))),
        Err((RefusalKind::StaleBorrow, Some(0)))
    );
    assert_eq!(refusal("live_box", &body(&format!("{read}{drop}"))), Ok(()));
}

const LIST: &str = r#"core v1
type t0 = own "app@1/main/List" { items: seq u64 }
sig g0 = (&mut t0, u64, u64) -> ()
pointee p0 = storage seq u64
pointee p1 = place u64
inst n0 = app@1/main/f [] []
"#;

#[test]
pub(super) fn a_pointer_into_a_grown_carrier_is_stale() {
    let body = |order: &str| {
        format!(
            "{LIST}fn f0 = n0 g0 {{
  addr a0 = v0 field 0 seq len : u64
  addr a1 = v0 field 0 deref index v1 : u64
  addr a2 = v0 : t0
  addr a3 = v5 : u64
b0(v0: ptr(place t0), v1: u64, v2: u64):
  address a0
  v3: u64 = read a0
  v4: bool = lt v1, v3
  branch v4, b1, b2
b1:
  address a1
  v5: ptr p1 = pointer a1
  address a2
  address a3
{order}  return
b2:
  return
}}
"
        )
    };
    let grow = "  v6: ptr p0, v7: u64 = grow a2 align 8 charge v2 capacity v2 moved v3 refund v2\n";
    let store = "  store a3, v2\n";
    assert_eq!(
        refusal("grown", &body(&format!("{grow}{store}"))),
        Err((RefusalKind::StaleBorrow, Some(1)))
    );
    assert_eq!(
        refusal("not_grown", &body(&format!("{store}{grow}"))),
        Ok(())
    );
}

#[test]
pub(super) fn a_non_taking_word_holds_its_region_token() {
    let body = |actions: &str| {
        format!(
            r#"core v1
type t0 = scoped "Handle" {{ r: ptr(token region) }}
sig g0 = () -> ()
inst n0 = app@1/main/f [] []
fn f0 = n0 g0 {{
  slot s0 = t0
  addr a0 = s0 field 0 : ptr(token region)
b0:
  live s0
  v0: ptr(token region) = region_open
  address a0
  store a0, v0
{actions}  dead s0
  return
}}
"#
        )
    };
    let read = "  v1: ptr(token region) = read a0\n";
    let close = "  region_close v0\n";
    assert_eq!(
        refusal("live_token", &body(&format!("{read}{close}"))),
        Ok(())
    );
    assert_eq!(
        refusal("closed_token", &body(&format!("{close}{read}"))),
        Err((RefusalKind::StaleBorrow, Some(0)))
    );
}

#[test]
pub(super) fn a_word_holding_a_pointer_to_a_dead_slot_is_stale() {
    let body = |order: &str| {
        format!(
            r#"core v1
type t0 = scoped "app@1/main/View" {{ p: ptr p0 }}
pointee p0 = place u64
sig g0 = (u64) -> (u64)
inst n0 = app@1/main/f [] []
fn f0 = n0 g0 {{
  slot s0 = u64
  slot s1 = t0
  addr a0 = s0 : u64
  addr a1 = s1 field 0 : ptr p0
  addr a2 = v2 : u64
b0(v0: u64):
  live s0
  live s1
  address a0
  address a1
  store a0, v0
  v1: ptr p0 = pointer a0
  store a1, v1
{order}  dead s1
  return v3
}}
"#
        )
    };
    let dead = "  dead s0\n";
    let load = "  v2: ptr p0 = read a1\n  address a2\n  v3: u64 = read a2\n";
    assert_eq!(
        refusal("dead_slot", &body(&format!("{dead}{load}"))),
        Err((RefusalKind::StaleBorrow, Some(0)))
    );
    assert_eq!(
        refusal("live_slot", &body(&format!("{load}{dead}"))),
        Ok(())
    );
    let rewritten = r#"core v1
type t0 = scoped "app@1/main/View" { p: ptr p0 }
pointee p0 = place u64
sig g0 = (u64) -> (u64)
inst n0 = app@1/main/f [] []
fn f0 = n0 g0 {
  slot s0 = u64
  slot s1 = t0
  slot s2 = u64
  addr a0 = s0 : u64
  addr a1 = s1 field 0 : ptr p0
  addr a2 = v2 : u64
  addr a3 = s2 : u64
  addr a4 = s1 field 0 : ptr p0
b0(v0: u64):
  live s0
  live s1
  live s2
  address a0
  address a1
  address a3
  address a4
  store a0, v0
  v1: ptr p0 = pointer a0
  store a1, v1
  store a3, v0
  v4: ptr p0 = pointer a3
  store a4, v4
  dead s0
  v2: ptr p0 = read a1
  address a2
  v3: u64 = read a2
  dead s1
  return v3
}
"#;
    assert_eq!(refusal("rewritten_word", rewritten), Ok(()));
    let direct = |order: &str| {
        format!(
            r#"core v1
sig g0 = (u64) -> (u64)
pointee p0 = place u64
inst n0 = app@1/main/f [] []
fn f0 = n0 g0 {{
  slot s0 = u64
  addr a0 = s0 : u64
  addr a1 = v1 : u64
b0(v0: u64):
  live s0
  address a0
  store a0, v0
  v1: ptr p0 = pointer a0
{order}  return v2
}}
"#
        )
    };
    let read = "  address a1\n  v2: u64 = read a1\n";
    assert_eq!(
        refusal("dead_pointer", &direct(&format!("{dead}{read}"))),
        Err((RefusalKind::StaleBorrow, Some(0)))
    );
    assert_eq!(
        refusal("live_pointer", &direct(&format!("{read}{dead}"))),
        Ok(())
    );
}

#[test]
pub(super) fn a_pointer_to_an_overwritten_case_field_is_stale() {
    let body = |order: &str| {
        format!(
            r#"core v1
type t0 = own "app@1/main/Maybe" | None {{ }} | Some {{ x: u64 }}
pointee p0 = place u64
sig g0 = (u64) -> (u64)
inst n0 = app@1/main/f [] []
fn f0 = n0 g0 {{
  slot s0 = t0
  addr a0 = s0 : t0
  addr a1 = s0 case 1 0 : u64
  addr a2 = v1 : u64
b0(v0: u64):
  live s0
  address a0
  set_case a0, 1
  address a1
  store a1, v0
  v1: ptr p0 = pointer a1
  address a2
{order}  dead s0
  return v2
}}
"#
        )
    };
    let (reset, read) = ("  set_case a0, 0\n", "  v2: u64 = read a2\n");
    assert_eq!(
        refusal("other_case", &body(&format!("{reset}{read}"))),
        Err((RefusalKind::StaleBorrow, Some(0)))
    );
    assert_eq!(
        refusal("same_case", &body(&format!("{read}{reset}"))),
        Ok(())
    );
    let again = "  set_case a0, 1\n";
    assert_eq!(
        refusal("case_again", &body(&format!("{again}{read}{reset}"))),
        Ok(())
    );
    let boxed = |order: &str| {
        format!(
            r#"core v1
type t0 = own "app@1/main/Maybe" | None {{ }} | Some {{ x: u64 }}
type t1 = own "app@1/main/Holder" {{ b: box t0 }}
pointee p0 = place u64
sig g0 = (&mut t1, u64) -> (u64)
inst n0 = app@1/main/f [] []
fn f0 = n0 g0 {{
  addr a0 = v0 field 0 deref : t0
  addr a1 = a0 case 1 0 : u64
  addr a2 = v2 : u64
b0(v0: ptr(place t1), v1: u64):
  address a0
  v3: u32 = case a0
  switch v3 [1 -> b1] else b2
b1:
  address a1
  v2: ptr p0 = pointer a1
  address a2
{order}  store a1, v1
  set_case a0, 1
  return v4
b2:
  return v1
}}
"#
        )
    };
    let (reset, read) = ("  set_case a0, 0\n", "  v4: u64 = read a2\n");
    assert_eq!(
        refusal("boxed_other_case", &boxed(&format!("{reset}{read}"))),
        Err((RefusalKind::StaleBorrow, Some(1)))
    );
    assert_eq!(
        refusal("boxed_same_case", &boxed(&format!("{read}{reset}"))),
        Ok(())
    );
    let chain = r#"core v1
type t0 = own "app@1/main/Chain" | Nil { } | Link { 0: u64, 1: box t0 }
pointee p0 = place t0
pointee p1 = node box t0
sig g0 = (&mut t0) -> ()
inst n0 = app@1/main/f [] []
fn f0 = n0 g0 {
  addr a0 = v1 : t0
  addr a1 = a0 case 1 1 : ptr p1
  addr a2 = v3 : t0
  addr a3 = v1 : t0
b0(v0: ptr(place t0)):
  jump b1(v0)
b1(v1: ptr p0):
  address a0
  v2: u32 = case a0
  switch v2 [1 -> b2] else b3
b2:
  address a1
  v3: ptr p1 = read a1
  address a2
  v4: ptr p0 = pointer a2
  jump b1(v4)
b3:
  set_case a0, 0
  address a3
  v5: u32 = case a3
  return
}
"#;
    assert_eq!(refusal("chain", chain), Ok(()));
}

const RC: &str = r#"core v1
type t0 = own "app@1/main/Data" { v: u64 }
type t1 = own "app@1/main/H" { r: rc t0 }
pointee p0 = node rc t0
sig g0 = (&mut t1, u64) -> ()
inst n0 = app@1/main/f [] []
"#;

fn payload_write(before: &str, unwrap: bool) -> String {
    let write = format!("  address a1\n{before}  store a1, v1\n  return\n");
    let body = if unwrap {
        format!("  v3: bool = try_unwrap v2 rc\n  branch v3, b1, b2\nb1:\n{write}b2:\n  return\n")
    } else {
        write
    };
    format!(
        "{RC}fn f0 = n0 g0 {{
  addr a0 = v0 field 0 : ptr p0
  addr a1 = v2 field 1 field 0 : u64
b0(v0: ptr(place t1), v1: u64):
  address a0
  v2: ptr p0 = read a0
{body}}}
"
    )
}

#[test]
pub(super) fn a_counted_payload_written_without_try_unwrap_is_shared() {
    assert_eq!(
        refusal("unchecked", &payload_write("", false)),
        Err((RefusalKind::SharedPayloadWrite, Some(0)))
    );
    assert_eq!(refusal("unique", &payload_write("", true)), Ok(()));
}

#[test]
pub(super) fn a_counted_payload_shared_after_try_unwrap_is_shared() {
    let share = "  v4: ptr p0 = share v2 rc\n";
    let release = "  release v4 rc t0\n";
    let write =
        payload_write(share, true).replace("  return\nb2:", &format!("{release}  return\nb2:"));
    assert_eq!(
        refusal("shared_again", &write),
        Err((RefusalKind::SharedPayloadWrite, Some(1)))
    );
    let after =
        payload_write("", true).replace("  return\nb2:", &format!("{share}{release}  return\nb2:"));
    assert_eq!(refusal("shared_after", &after), Ok(()));
}

#[test]
pub(super) fn a_pointer_read_from_a_view_is_not_written_through() {
    let body = |loan: &str, access: &str| {
        format!(
            r#"core v1
type t0 = scoped "app@1/main/View" {{ p: ptr p0 }}
pointee p0 = place u64
sig g0 = (&{loan} t0, u64) -> ()
inst n0 = app@1/main/f [] []
fn f0 = n0 g0 {{
  addr a0 = v0 field 0 : ptr p0
  addr a1 = v2 : u64
b0(v0: ptr(place t0), v1: u64):
  address a0
  v2: ptr p0 = read a0
  address a1
{access}  return
}}
"#
        )
    };
    let (write, read) = ("  store a1, v1\n", "  v3: u64 = read a1\n");
    assert_eq!(
        refusal("view_write", &body("view", write)),
        Err((RefusalKind::WriteThroughShared, Some(0)))
    );
    assert_eq!(refusal("view_read", &body("view", read)), Ok(()));
    assert_eq!(refusal("mut_write", &body("mut", write)), Ok(()));
}

#[test]
pub(super) fn a_lent_copy_of_a_given_up_box_is_stale() {
    let body = |order: &str| {
        format!(
            "{BOX}sig g0 = (&take t1) -> (u64)
fn f0 = n0 g0 {{
  slot s0 = t1
  addr a0 = v0 : t1
  addr a1 = v0 field 0 : ptr p0
  addr a2 = s0 : t1
  addr a3 = s0 field 0 : ptr p0
  addr a4 = v2 field 0 : u64
b0(v0: ptr(place t1)):
  live s0
  address a0
  address a1
  address a2
  address a3
  copy a2, a0, whole lend
  v4: u64 = const 8
{order}  dead s0
  return v3
}}
"
        )
    };
    let free = "  v1: ptr p0 = take a1\n  free v1 charge v4\n";
    let walk = "  v2: ptr p0 = read a3\n  address a4\n  v3: u64 = read a4\n";
    assert_eq!(
        refusal("freed_source", &body(&format!("{free}{walk}"))),
        Err((RefusalKind::StaleBorrow, Some(0)))
    );
    assert_eq!(
        refusal("live_source", &body(&format!("{walk}{free}"))),
        Ok(())
    );
}

#[test]
pub(super) fn a_walk_through_a_borrow_to_a_dropped_field_is_refused() {
    let body = |order: &str| {
        format!(
            r#"core v1
type t0 = own "app@1/main/Leaf" {{ x: u64 }}
type t1 = own "app@1/main/Holder" {{ b: box t0 }}
type t2 = own "app@1/main/Outer" {{ h: t1, n: u64 }}
type t3 = own "app@1/main/Boxed" {{ o: box t2 }}
pointee p0 = node box t0
pointee p1 = node box t2
pointee p2 = place t2
sig g0 = (&take t3) -> ()
inst n0 = app@1/main/f [] []
fn f0 = n0 g0 {{
  addr a0 = v0 field 0 : ptr p1
  addr a1 = v0 field 0 deref : t2
  addr a2 = a1 field 0 : t1
  addr a3 = v1 field 0 field 0 : ptr p0
b0(v0: ptr(place t3)):
  address a0
  address a1
  address a2
  v1: ptr p2 = pointer a1
  address a3
{order}  return
}}
"#
        )
    };
    let (drop, read) = ("  drop a2 t1\n", "  v2: ptr p0 = read a3\n");
    assert_eq!(
        refusal("dropped_field", &body(&format!("{drop}{read}"))),
        Err((RefusalKind::UseDroppedThrough, Some(0)))
    );
    assert_eq!(
        refusal("live_field", &body(&format!("{read}{drop}"))),
        Ok(())
    );
    let taken = r#"core v1
type t0 = own "app@1/main/Leaf" { x: u64 }
type t1 = own "app@1/main/Holder" { b: box t0 }
type t2 = own "app@1/main/Outer" { h: t1, n: u64 }
type t3 = own "app@1/main/Boxed" { o: box t2 }
pointee p0 = node box t2
pointee p1 = place t3
sig g0 = (&take t3) -> ()
inst n0 = app@1/main/f [] []
fn f0 = n0 g0 {
  addr a0 = v0 : t3
  addr a1 = v1 field 0 : ptr p0
  addr a2 = v1 field 0 deref field 0 : t1
b0(v0: ptr(place t3)):
  address a0
  v1: ptr p1 = pointer a0
  address a2
  drop a2 t1
  address a1
  v2: ptr p0 = take a1
  v3: u64 = const 16
  free v2 charge v3
  return
}
"#;
    assert_eq!(refusal("taken_word", taken), Ok(()));
}

#[test]
pub(super) fn a_pointer_into_a_freed_block_is_stale() {
    let body = |order: &str| {
        format!(
            "{BOX}pointee p1 = place u64
sig g0 = (own p0) -> ()
fn f0 = n0 g0 {{
  addr a0 = v0 field 0 : u64
  addr a1 = v1 : u64
b0(v0: ptr p0):
  v2: u64 = const 8
  address a0
  v1: ptr p1 = pointer a0
{order}  return
}}
"
        )
    };
    let (free, read) = (
        "  free v0 charge v2\n",
        "  address a1\n  v3: u64 = read a1\n",
    );
    assert_eq!(
        refusal("freed_block", &body(&format!("{free}{read}"))),
        Err((RefusalKind::StaleBorrow, Some(0)))
    );
    assert_eq!(
        refusal("live_block", &body(&format!("{read}{free}"))),
        Ok(())
    );
    let given = |order: &str| {
        format!(
            "{BOX}pointee p1 = place u64
sig g0 = (own p0) -> ()
fn f0 = n0 g0 {{
  addr a0 = v0 field 0 : u64
  addr a1 = v1 : u64
b0(v0: ptr p0):
  v2: u64 = const 8
  address a0
  v1: ptr p1 = pointer a0
  jump b1(v0)
b1(v4: ptr p0):
{order}  return
}}
"
        )
    };
    let free = "  free v4 charge v2\n";
    assert_eq!(
        refusal("given_block", &given(&format!("{free}{read}"))),
        Err((RefusalKind::StaleBorrow, Some(1)))
    );
    assert_eq!(
        refusal("given_live", &given(&format!("{read}{free}"))),
        Ok(())
    );
}

const SPAN: &str = r#"core v1
type t0 = scoped "Span" { data: view seq u64 }
inst n0 = core@1/m/probe [] []
"#;

#[test]
pub(super) fn a_view_carrier_dies_with_its_block() {
    let body = |order: &str| {
        format!(
            "{SPAN}sig g0 = () -> ()
fn f0 = n0 g0 {{
  slot s0 = t0
  addr a0 = s0 : t0
  addr a1 = a0 field 0 deref index v5 : u64
b0:
  live s0
  v0: u64 = const 8
  v5: u64 = const 0
  v1: ptr(storage seq u64), v2: u64 = alloc for seq u64 capacity v0 align 8 charge v0
  v6: ptr(storage seq u64) = const 0x0
  v7: bool = ne v1, v6
  branch v7, b1, b2
b1:
  address a0
  carrier a0 block v1, v0, v0
  address a1
{order}  dead s0
  return
b2:
  dead s0
  return
}}
"
        )
    };
    let (free, again) = (
        "  free v1 charge v0\n",
        "  v3: ptr(storage seq u64), v4: u64 = alloc for seq u64 capacity v0 align 8 charge v0\n",
    );
    let other = "  free v3 charge v0\n";
    let read = "  v8: u64 = read a1\n";
    assert_eq!(
        refusal("freed_view", &body(&format!("{free}{again}{read}{other}"))),
        Err((RefusalKind::StaleBorrow, Some(1)))
    );
    assert_eq!(
        refusal("live_view", &body(&format!("{again}{read}{free}{other}"))),
        Ok(())
    );
    assert_eq!(
        refusal(
            "write_live_view",
            &body(&format!("{again}  store a1, v0\n{free}{other}"))
        ),
        Err((RefusalKind::WriteThroughShared, Some(1)))
    );
    let buffer = |order: &str| {
        body(order)
            .replace("view seq u64", "mut seq u64")
            .replace("v1: ptr(storage seq u64), v2: u64 = alloc for seq u64 capacity v0 align 8 charge v0",
                     "v3: ptr(token region) = region_open\n  v1: ptr(storage seq u8), v2: u64, v4: u64 = alloc region v0 align 8 charge v0 in v3")
            .replace("mut seq u64", "mut seq u8")
            .replace("v6: ptr(storage seq u64)", "v6: ptr(storage seq u8)")
            .replace("index v5 : u64", "index v5 : u8")
            .replace("  address a1\n", "  address a1\n  v8: u8 = const 1\n")
            .replace("b2:\n  dead", "b2:\n  region_close v3\n  dead")
    };
    assert_eq!(
        refusal(
            "write_live_buffer",
            &buffer("  store a1, v8\n  region_close v3\n")
        ),
        Ok(())
    );
    assert_eq!(
        refusal(
            "write_closed_buffer",
            &buffer("  region_close v3\n  store a1, v8\n")
        ),
        Err((RefusalKind::StaleBorrow, Some(1)))
    );
}

#[test]
pub(super) fn a_freed_block_does_not_leave_in_a_view() {
    let body = |free: &str| {
        format!(
            "{SPAN}sig g0 = (&mut t0) -> ()
fn f0 = n0 g0 {{
  slot s0 = t0
  addr a0 = s0 : t0
  addr a1 = v0 : t0
b0(v0: ptr(place t0)):
  live s0
  v1: u64 = const 8
  v2: ptr(storage seq u64), v3: u64 = alloc for seq u64 capacity v1 align 8 charge v1
  v4: ptr(storage seq u64) = const 0x0
  v5: bool = ne v2, v4
  branch v5, b1, b2
b1:
  address a0
  carrier a0 block v2, v1, v1
  address a1
  copy a1, a0, whole
{free}  dead s0
  return
b2:
  dead s0
  return
}}
"
        )
    };
    assert_eq!(
        refusal("freed_out", &body("  free v2 charge v1\n")),
        Err((RefusalKind::StaleBorrow, Some(1)))
    );
    assert_eq!(refusal("leaked_out", &body("")), Ok(()));
}

#[test]
pub(super) fn a_region_block_dies_with_its_region() {
    let body = |order: &str| {
        format!(
            r#"core v1
type t0 = scoped "Blob" {{ data: mut seq u8 }}
inst n0 = core@1/m/probe [] []
sig g0 = () -> (u8)
fn f0 = n0 g0 {{
  slot s0 = t0
  addr a0 = s0 : t0
  addr a1 = a0 field 0 deref byte v5 : u8
b0:
  live s0
  v0: u64 = const 8
  v5: u64 = const 0
  v2: ptr(token region) = region_open
  v1: ptr(storage seq u8), v3: u64, v4: u64 = alloc region v0 align 8 charge v0 in v2
  v6: ptr(storage seq u8) = const 0x0
  v7: bool = ne v1, v6
  branch v7, b1, b2
b1:
  address a0
  carrier a0 block v1, v0, v0
  address a1
  v9: u8 = const 1
  store a1, v9
{order}  dead s0
  return v8
b2:
  region_close v2
  dead s0
  v10: u8 = const 0
  return v10
}}
"#
        )
    };
    let (close, read) = ("  region_close v2\n", "  v8: u8 = read a1\n");
    assert_eq!(
        refusal("closed_region", &body(&format!("{close}{read}"))),
        Err((RefusalKind::StaleBorrow, Some(1)))
    );
    assert_eq!(
        refusal("open_region", &body(&format!("{read}{close}"))),
        Ok(())
    );
}

#[test]
pub(super) fn a_borrow_behind_a_box_is_stale_across_a_view_call() {
    let body = |order: &str| {
        format!(
            r#"core v1
type t0 = own "app@1/main/List" {{ items: seq u64 }}
type t1 = own "app@1/main/Holder" {{ node: box t0 }}
type t2 = scoped "app@1/main/Span" {{ data: view seq u64 }}
pointee p0 = node box t0
pointee p1 = storage seq u64
sig g0 = () -> (u64)
sig g1 = (&view t1) -> ()
inst n0 = app@1/main/probe [] []
inst n1 = app@1/main/swap [] []
fn f0 = n0 g0 {{
  slot s0 = t1
  slot s1 = t2
  addr a0 = s0 : t1
  addr a1 = s0 field 0 : ptr p0
  addr a2 = v1 : t0
  addr a3 = a2 field 0 deref index v5 : u64
  addr a4 = s0 field 0 deref : t0
  addr a5 = s1 : t2
  addr a6 = a5 field 0 deref index v5 : u64
  addr a7 = a4 field 0 seq len : u64
  addr a8 = a5 field 0 seq len : u64
b0:
  v0: u64 = const 24
  v1: ptr p0, v2: u64 = alloc for box t0 v0 align 8 charge v0
  v3: ptr p0 = const 0x0
  v4: bool = ne v1, v3
  branch v4, b1, b7
b1:
  v5: u64 = const 0
  v6: u64 = const 1
  v7: u64 = const 16
  v8: u64 = const 2
  v9: ptr p1, v10: u64 = alloc for seq u64 capacity v8 align 8 charge v7
  v11: ptr p1 = const 0x0
  v12: bool = ne v9, v11
  branch v12, b2, b6
b2:
  live s0
  live s1
  address a0
  address a1
  address a2
  carrier a2 block v9, v8, v8
  v13: u64 = const 42
  address a3
  store a3, v13
  store a1, v1
  address a4
  address a7
  v14: u64 = read a7
  v15: bool = le v6, v14
  branch v15, b3, b5
b3:
  address a5
  carrier a5 slice a4, v5, v6
  address a8
  v16: u64 = read a8
  v17: bool = lt v5, v16
  branch v17, b4, b5
b4:
  address a6
{order}  drop a0 t1
  dead s1
  dead s0
  return v18
b5:
  drop a0 t1
  dead s1
  dead s0
  return v5
b6:
  free v1 charge v0
  return v5
b7:
  v19: u64 = const 0
  return v19
}}
fn f1 = n1 g1 {{
  addr a0 = v0 field 0 deref : t0
  addr a1 = a0 field 0 seq data : ptr p1
b0(v0: ptr(place t1)):
  address a0
  address a1
  v1: ptr p1 = take a1
  v2: u64 = const 16
  free v1 charge v2
  v3: u64 = const 2
  v4: ptr p1, v5: u64 = alloc for seq u64 capacity v3 align 8 charge v2
  v6: ptr p1 = const 0x0
  v7: bool = ne v4, v6
  branch v7, b1, b2
b1:
  v8: u64 = const 0
  carrier a0 block v4, v8, v3
  return
b2:
  carrier a0 empty
  return
}}
"#
        )
    };
    let call = "  call f1 g1 (&a0)\n";
    let read = "  v18: u64 = read a6\n";
    assert_eq!(
        refusal("stale_after_view_call", &body(&format!("{call}{read}"))),
        Err((RefusalKind::StaleBorrow, Some(4)))
    );
    assert_eq!(
        refusal("live_before_view_call", &body(&format!("{read}{call}"))),
        Ok(())
    );
    let direct = r#"core v1
type t0 = own "app@1/main/List" { items: seq u64 }
type t1 = scoped "app@1/main/Span" { data: view seq u64 }
sig g0 = (&view t0) -> (u64)
sig g1 = (&view t0) -> ()
inst n0 = app@1/main/direct [] []
inst n1 = app@1/main/observe [] []
fn f0 = n0 g0 {
  slot s0 = t1
  addr a0 = v0 : t0
  addr a1 = s0 : t1
  addr a2 = a1 field 0 deref index v1 : u64
  addr a3 = a0 field 0 seq len : u64
  addr a4 = a1 field 0 seq len : u64
b0(v0: ptr(place t0)):
  live s0
  v1: u64 = const 0
  v2: u64 = const 1
  address a0
  address a3
  v3: u64 = read a3
  v4: bool = le v2, v3
  branch v4, b1, b3
b1:
  address a1
  carrier a1 slice a0, v1, v2
  call f1 g1 (&a0)
  address a4
  v5: u64 = read a4
  v6: bool = lt v1, v5
  branch v6, b2, b3
b2:
  address a2
  v7: u64 = read a2
  dead s0
  return v7
b3:
  dead s0
  return v1
}
fn f1 = n1 g1 extern
"#;
    assert_eq!(refusal("direct_slice_survives_view_call", direct), Ok(()));
}

pub(super) mod joins;
pub(super) mod region;
pub(super) mod view_storage;
