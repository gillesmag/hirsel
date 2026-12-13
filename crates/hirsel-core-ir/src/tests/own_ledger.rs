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

const BOXES: &str = r#"core v1
type t0 = own "app@1/main/Leaf" { x: u64 }
type t1 = own "app@1/main/Holder" { b: box t0 }
type t2 = own "app@1/main/List" { items: seq t1 }
pointee p0 = node box t0
pointee p1 = place t1
pointee p2 = storage seq t1
inst n0 = app@1/main/f [] []
"#;

const TEXTS: &str = r#"core v1
type t0 = own "app@1/main/Text" { bytes: seq u8 }
type t1 = own "app@1/main/Texts" { items: seq t0 }
pointee p0 = storage seq t0
inst n0 = app@1/main/f [] []
"#;

#[test]
pub(super) fn a_length_store_does_not_cover_a_dropped_element() {
    let body = |between: &str| {
        format!(
            "{BOXES}sig g0 = (&mut t2) -> (u64)
fn f0 = n0 g0 {{
  addr a0 = v0 field 0 seq len : u64
  addr a1 = v0 field 0 deref index v2 : t1
  addr a2 = v0 field 0 deref index v2 field 0 deref field 0 : u64
b0(v0: ptr(place t2)):
  address a0
  v1: u64 = read a0
  v2: u64 = const 3
  v3: bool = lt v2, v1
  branch v3, b1, b2
b1:
{between}  address a2
  v4: u64 = read a2
  return v4
b2:
  return v2
}}
"
        )
    };
    let drop = "  address a1\n  drop a1 t1\n  store a0, v1\n";
    assert_eq!(
        refusal("dropped_then_raised", &body(drop)),
        Err((RefusalKind::ElementHole, Some(1)))
    );
    assert_eq!(refusal("live_element", &body("")), Ok(()));
}

#[test]
pub(super) fn a_core_instance_name_buys_no_element_trust() {
    for inst in ["app@1/main/f", "core@1/list/f"] {
        let text = BOXES.replace("app@1/main/f", inst)
            + "sig g0 = (&mut t2) -> ()
fn f0 = n0 g0 {
  addr a0 = v0 field 0 seq len : u64
  addr a1 = v0 field 0 deref index v2 : t1
b0(v0: ptr(place t2)):
  address a0
  v1: u64 = read a0
  v2: u64 = const 0
  v3: bool = lt v2, v1
  branch v3, b1, b2
b1:
  address a1
  drop a1 t1
  address a1
  drop a1 t1
  return
b2:
  return
}
";
        assert_eq!(
            refusal(inst, &text),
            Err((RefusalKind::ElementHole, Some(1))),
            "{inst}"
        );
    }
}

#[test]
pub(super) fn a_raw_length_store_over_dropped_elements_is_refused() {
    let text = format!(
        "{TEXTS}sig g0 = (&mut t1) -> (u64)
fn f0 = n0 g0 {{
  addr a0 = v0 field 0 seq len : u64
  addr a1 = v0 field 0 seq cap : u64
  addr a2 = v0 : t1
  addr a3 = v0 field 0 deref index v4 field 0 seq len : u64
b0(v0: ptr(place t1)):
  address a0
  address a1
  v1: u64 = read a0
  v2: u64 = read a1
  v3: u64 = const 5
  v4: u64 = const 0
  v5: bool = le v3, v2
  branch v5, b1, b3
b1:
  address a2
  seq_truncate a2, v4 t0
  address a1
  v7: u64 = read a1
  v8: bool = le v3, v7
  branch v8, b2, b3
b2:
  address a0
  store a0, v3
  address a3
  v6: u64 = read a3
  return v6
b3:
  return v4
}}
"
    );
    assert_eq!(
        refusal("raised_over_dropped", &text),
        Err((RefusalKind::LenWord, Some(2)))
    );
    let map = r#"core v1
type t0 = own "app@1/main/Leaf" { x: u64 }
type t1 = own "app@1/main/Holder" { b: box t0 }
type t2 = own "app@1/main/Map" { m: map u64 t1 }
inst n0 = app@1/main/f [] []
sig g0 = (&mut t2) -> ()
fn f0 = n0 g0 {
  addr a0 = v0 field 0 seq len : u64
  addr a1 = v0 field 0 seq cap : u64
b0(v0: ptr(place t2)):
  address a0
  address a1
  v1: u64 = const 1
  v2: u64 = read a1
  v3: bool = le v1, v2
  branch v3, b1, b2
b1:
  store a0, v1
  return
b2:
  return
}
"#;
    assert_eq!(
        refusal("map_slots", map),
        Err((RefusalKind::LenWord, Some(1)))
    );
    let columns = r#"core v1
type t0 = own "app@1/main/Leaf" { x: u64 }
type t1 = own "app@1/main/Row" { k: u64, b: box t0 }
type t2 = own "app@1/main/Cols" { c: columns t1 }
inst n0 = app@1/main/f [] []
sig g0 = (&mut t2) -> ()
fn f0 = n0 g0 {
  addr a0 = v0 field 0 seq len : u64
  addr a1 = v0 field 0 seq cap : u64
b0(v0: ptr(place t2)):
  address a0
  address a1
  v1: u64 = read a0
  v2: u64 = read a1
  v3: u64 = const 1
  v4: u64 = add v1, v3
  v5: bool = le v4, v2
  branch v5, b1, b2
b1:
  store a0, v4
  return
b2:
  return
}
"#;
    assert_eq!(
        refusal("columns_len", columns),
        Err((RefusalKind::LenWord, Some(1)))
    );
}

#[test]
pub(super) fn a_push_needs_a_proof_of_room() {
    let body = |test: &str| {
        format!(
            "{TEXTS}sig g0 = (&mut t1, &take t0) -> ()
fn f0 = n0 g0 {{
  addr a0 = v0 field 0 seq len : u64
  addr a1 = v0 field 0 seq cap : u64
  addr a2 = v0 : t1
  addr a3 = v1 : t0
b0(v0: ptr(place t1), v1: ptr(place t0)):
  address a0
  address a1
  v2: u64 = read a0
  v3: u64 = read a1
  v4: bool = {test} v2, v3
  branch v4, b1, b2
b1:
  address a2
  address a3
  seq_push a2, a3
  return
b2:
  address a3
  drop a3 t0
  return
}}
"
        )
    };
    assert_eq!(
        refusal("push_at_cap", &body("le")),
        Err((RefusalKind::LenWord, Some(1)))
    );
    assert_eq!(refusal("push_below_cap", &body("lt")), Ok(()));
}

#[test]
pub(super) fn an_element_hole_does_not_live_across_a_call() {
    let body = |between: &str| {
        format!(
            "{BOXES}sig g0 = (&mut t2, u64, &take t1) -> ()
sig g1 = () -> ()
inst n1 = app@1/main/g [] []
fn f0 = n0 g0 {{
  addr a0 = v0 field 0 seq len : u64
  addr a1 = v0 field 0 deref index v1 : t1
  addr a2 = v2 : t1
  addr a3 = v5 : t1
b0(v0: ptr(place t2), v1: u64, v2: ptr(place t1)):
  address a0
  v3: u64 = read a0
  v4: bool = lt v1, v3
  branch v4, b1, b2
b1:
  address a1
  v5: ptr p1 = pointer a1
  drop a1 t1
{between}  address a3
  address a2
  copy a3, a2, whole move
  return
b2:
  address a2
  drop a2 t1
  return
}}
fn f1 = n1 g1 extern
"
        )
    };
    assert_eq!(
        refusal("call_in_hole", &body("  call f1 g1 ()\n")),
        Err((RefusalKind::ElementHole, Some(1)))
    );
    assert_eq!(refusal("refilled_in_place", &body("")), Ok(()));
}

#[test]
pub(super) fn a_pointer_to_a_popped_element_is_stale() {
    let body = |walk: &str, after: &str| {
        format!(
            "{BOXES}sig g0 = (&mut t2) -> (u64)
fn f0 = n0 g0 {{
  slot s0 = t1
  addr a0 = v0 field 0 seq len : u64
  addr a1 = v0 field 0 deref index v4 : t1
  addr a2 = v0 : t2
  addr a3 = s0 : t1
  addr a4 = v6 field 0 deref field 0 : u64
b0(v0: ptr(place t2)):
  address a0
  v1: u64 = read a0
  v2: u64 = const 0
  v3: u64 = const 1
  v4: u64 = sub v1, v3
  v5: bool = lt v4, v1
  branch v5, b1, b2
b1:
  address a1
  v6: ptr p1 = pointer a1
{walk}  live s0
  address a2
  address a3
  seq_pop a2, a3
  drop a3 t1
  dead s0
{after}  return v7
b2:
  return v2
}}
"
        )
    };
    let walk = "  address a4\n  v7: u64 = read a4\n";
    assert_eq!(
        refusal("walk_after_pop", &body("", walk)),
        Err((RefusalKind::StaleBorrow, Some(1)))
    );
    assert_eq!(refusal("walk_before_pop", &body(walk, "")), Ok(()));
}

#[test]
pub(super) fn a_raw_data_store_is_refused() {
    let text = format!(
        "{TEXTS}sig g0 = (&mut t1) -> ()
fn f0 = n0 g0 {{
  addr a0 = v0 field 0 seq data : ptr p0
  addr a1 = v0 field 0 seq cap : u64
  slot s0 = ptr p0
  addr a2 = s0 : ptr p0
b0(v0: ptr(place t1)):
  live s0
  address a0
  address a1
  v1: u64 = read a1
  v2: u64 = const 24
  v3: u64 = mul v1, v2
  v4: ptr p0 = take a0
  free v4 charge v3
  v5: u64 = const 1
  v6: ptr p0, v7: u64 = alloc for seq t0 capacity v5 align 8 charge v2
  address a2
  store a2, v6
  copy a0, a2, whole
  dead s0
  return
}}
"
    );
    assert_eq!(
        refusal("smaller_block", &text),
        Err((RefusalKind::LenWord, Some(0)))
    );
}

#[test]
pub(super) fn a_sub_field_hole_hides_every_element() {
    let body = |order: &str| {
        format!(
            "{BOXES}sig g0 = (&mut t2, u64, u64) -> (u64)
fn f0 = n0 g0 {{
  addr a0 = v0 field 0 seq len : u64
  addr a1 = v0 field 0 deref index v1 field 0 : ptr p0
  addr a2 = v0 field 0 deref index v2 field 0 deref field 0 : u64
b0(v0: ptr(place t2), v1: u64, v2: u64):
  address a0
  v3: u64 = read a0
  v4: bool = lt v1, v3
  v5: bool = lt v2, v3
  v6: bool = bitand v4, v5
  branch v6, b1, b2
b1:
{order}  return v8
b2:
  v9: u64 = const 0
  return v9
}}
"
        )
    };
    let (take, read) = (
        "  address a1\n  v7: ptr p0 = take a1\n",
        "  address a2\n  v8: u64 = read a2\n",
    );
    let refill = "  store a1, v7\n";
    assert_eq!(
        refusal("read_in_hole", &body(&format!("{take}{read}{refill}"))),
        Err((RefusalKind::ElementHole, Some(1)))
    );
    assert_eq!(
        refusal("read_after_refill", &body(&format!("{take}{refill}{read}"))),
        Ok(())
    );
}

#[test]
pub(super) fn a_ranged_move_out_of_owning_elements_is_refused() {
    let body = |count: &str| {
        format!(
            "{TEXTS}sig g0 = (&mut t1, &mut t1, u64) -> ()
fn f0 = n0 g0 {{
  addr a0 = v0 field 0 seq len : u64
  addr a1 = v1 field 0 seq len : u64
  addr a2 = v1 field 0 seq cap : u64
  addr a3 = v0 field 0 deref index v3 : t0
  addr a4 = v1 field 0 deref index v3 : t0
b0(v0: ptr(place t1), v1: ptr(place t1), v2: u64):
  address a0
  address a1
  address a2
  v3: u64 = const 0
  v4: u64 = read a0
  v5: u64 = read a1
  v6: u64 = read a2
  v7: u64 = {count}
  v8: bool = le v7, v4
  v9: bool = le v7, v5
  v10: bool = bitand v8, v9
  branch v10, b1, b2
b1:
  address a3
  address a4
  copy a4, a3, elements v7 move
  return
b2:
  return
}}
"
        )
    };
    assert_eq!(
        refusal("ranged_move", &body("add v2, v3")),
        Err((RefusalKind::ElementHole, Some(1)))
    );
    assert_eq!(refusal("empty_ranged_move", &body("const 0")), Ok(()));
}

#[test]
pub(super) fn an_install_with_live_elements_is_refused() {
    let body = |len: &str| {
        format!(
            "{TEXTS}sig g0 = (&mut t1) -> ()
fn f0 = n0 g0 {{
  addr a0 = v0 : t1
b0(v0: ptr(place t1)):
  v1: u64 = const 4
  v2: u64 = const 96
  v3: ptr p0, v4: u64 = alloc for seq t0 capacity v1 align 8 charge v2
  v5: u64 = const {len}
  v6: ptr p0 = const 0x0
  v7: bool = ne v3, v6
  branch v7, b1, b2
b1:
  address a0
  drop a0 t1
  carrier a0 block v3, v5, v1
  return
b2:
  return
}}
"
        )
    };
    assert_eq!(
        refusal("install_len_4", &body("4")),
        Err((RefusalKind::LenWord, Some(1)))
    );
    assert_eq!(refusal("install_len_0", &body("0")), Ok(()));
}

#[test]
pub(super) fn a_hole_is_one_element_refilled_whole_in_its_block() {
    let body = |b1: &str, b2: &str| {
        format!(
            "{BOXES}sig g0 = (&mut t2, u64, u64, &take t1, &take t1) -> ()
fn f0 = n0 g0 {{
  addr a0 = v0 field 0 seq len : u64
  addr a1 = v0 field 0 deref index v1 : t1
  addr a2 = v0 field 0 deref index v2 : t1
  addr a3 = v3 : t1
  addr a4 = v4 : t1
  addr a5 = v3 field 0 : ptr p0
  addr a6 = a1 field 0 : ptr p0
b0(v0: ptr(place t2), v1: u64, v2: u64, v3: ptr(place t1), v4: ptr(place t1)):
  address a0
  v5: u64 = read a0
  v6: bool = lt v1, v5
  v7: bool = lt v2, v5
  v8: bool = bitand v6, v7
  branch v8, b1, b3
b1:
  address a1
  address a2
  address a3
  address a4
  address a5
  address a6
  drop a1 t1
{b1}b2:
{b2}  return
b3:
  address a3
  drop a3 t1
  address a4
  drop a4 t1
  return
}}
"
        )
    };
    let refill = "  copy a1, a3, whole move\n";
    let rest = "  drop a4 t1\n";
    let cases = [
        (
            "second_hole",
            format!("  drop a2 t1\n{refill}  copy a2, a4, whole move\n  jump b2\n"),
            String::new(),
        ),
        (
            "part_written",
            "  v9: ptr p0 = take a5\n  store a6, v9\n  jump b2\n".to_string(),
            rest.to_string(),
        ),
        (
            "across_edge",
            "  jump b2\n".to_string(),
            format!("{refill}{rest}"),
        ),
    ];
    for (name, b1, b2) in cases {
        assert_eq!(
            refusal(name, &body(&b1, &b2)),
            Err((RefusalKind::ElementHole, Some(1))),
            "{name}"
        );
    }
    let ok = body(&format!("{refill}  jump b2\n"), rest);
    assert_eq!(refusal("refilled_whole", &ok), Ok(()));
}

#[test]
pub(super) fn a_map_entry_is_held_to_the_element_ledger() {
    let text = r#"core v1
type t0 = own "app@1/main/Leaf" { x: u64 }
type t1 = own "app@1/main/Holder" { b: box t0 }
type t2 = own "app@1/main/Map" { m: map u64 t1 }
inst n0 = app@1/main/f [] []
sig g0 = (&mut t2) -> ()
fn f0 = n0 g0 {
  addr a0 = v0 field 0 seq len : u64
  addr a1 = v0 field 0 deref field 0 index v2 field 2 : t1
b0(v0: ptr(place t2)):
  address a0
  v1: u64 = read a0
  v2: u64 = const 0
  v3: bool = lt v2, v1
  branch v3, b1, b2
b1:
  address a1
  drop a1 t1
  address a1
  drop a1 t1
  return
b2:
  return
}
"#;
    assert_eq!(
        refusal("map", text),
        Err((RefusalKind::ElementHole, Some(1)))
    );
}

fn one_entry(b1: &str, b2: &str) -> String {
    format!(
        r#"core v1
type t0 = own "app@1/main/Leaf" {{ x: u64 }}
type t1 = own "app@1/main/Holder" {{ b: box t0 }}
type t2 = own "app@1/main/Map" {{ m: map u64 t1 }}
inst n0 = app@1/main/f [] []
sig g0 = (&mut t2) -> ()
fn f0 = n0 g0 {{
  addr a0 = v0 field 0 seq len : u64
  addr a1 = v0 field 0 deref field 0 index v2 field 2 : t1
  addr a2 = v0 field 0 deref field 0 index v2 field 0 : u64
b0(v0: ptr(place t2)):
  address a0
  v1: u64 = read a0
  v2: u64 = const 0
  v3: bool = lt v2, v1
  branch v3, b1, b3
b1:
{b1}b2:
{b2}  return
b3:
  return
}}
"#
    )
}

const LIVE: &str = "  address a2
  v4: u64 = read a2
  v5: bool = ne v4, v2
  branch v5, b2, b3
";

#[test]
pub(super) fn a_map_value_is_reached_only_in_a_live_entry() {
    let unproven = one_entry("  address a1\n  drop a1 t1\n  jump b2\n", "");
    assert_eq!(
        refusal("unproven", &unproven),
        Err((RefusalKind::ElementHole, Some(1)))
    );
    let live = one_entry(
        LIVE,
        "  address a1\n  drop a1 t1\n  address a2\n  store a2, v2\n",
    );
    assert_eq!(refusal("live", &live), Ok(()));
    let lent = |b2: &str| {
        one_entry(
            LIVE,
            &format!("  address a1\n  v6: ptr(place t1) = pointer a1\n{b2}"),
        )
        .replace("b0(v0", "  addr a3 = v6 : t1\nb0(v0")
    };
    let (drop, retire) = (
        "  address a3\n  drop a3 t1\n",
        "  address a2\n  store a2, v2\n",
    );
    assert_eq!(
        refusal("through_retired", &lent(&format!("{retire}{drop}"))),
        Err((RefusalKind::ElementHole, Some(2)))
    );
    assert_eq!(
        refusal("through_live", &lent(&format!("{drop}{retire}"))),
        Ok(())
    );
}

#[test]
pub(super) fn a_live_map_entry_is_killed_once() {
    let twice = one_entry(
        LIVE,
        "  address a1\n  drop a1 t1\n  drop a1 t1\n  address a2\n  store a2, v2\n",
    );
    assert_eq!(
        refusal("twice", &twice),
        Err((RefusalKind::ElementHole, Some(2)))
    );
    let left_live = one_entry(LIVE, "  address a1\n  drop a1 t1\n");
    assert_eq!(
        refusal("left_live", &left_live),
        Err((RefusalKind::ElementHole, Some(2)))
    );
}

#[test]
pub(super) fn a_vacant_map_entry_is_not_revived() {
    let revive = |v: u32| format!("  v{v}: u64 = const 1\n  address a2\n  store a2, v{v}\n");
    let unproven = one_entry(&format!("{}  jump b2\n", revive(4)), "");
    assert_eq!(
        refusal("revived", &unproven),
        Err((RefusalKind::ElementHole, Some(1)))
    );
    assert_eq!(refusal("kept_live", &one_entry(LIVE, &revive(6))), Ok(()));
}

#[test]
pub(super) fn a_write_of_an_exclusive_place_keeps_an_entry_live() {
    let text = one_entry(
        LIVE,
        "  address a1\n  address a2\n  address a3\n  set_case a3, 0\n  drop a1 t1\n  store a2, v2\n",
    )
    .replace(
        "inst n0",
        "type t3 = own \"app@1/main/Got\" | None { } | Some { 0: seq u8 }\ninst n0",
    )
    .replace("(&mut t2)", "(&mut t2, &mut t3)")
    .replace(
        "b0(v0: ptr(place t2))",
        "  addr a3 = v6 : t3\nb0(v0: ptr(place t2), v6: ptr(place t3))",
    );
    assert_eq!(refusal("own_bytes", &text), Ok(()));
}

#[test]
pub(super) fn a_columns_row_is_held_to_the_element_ledger() {
    let header = r#"core v1
type t0 = own "app@1/main/Leaf" { x: u64 }
type t1 = own "app@1/main/Holder" { b: box t0 }
type t2 = own "app@1/main/Row" { k: u64, b: box t0 }
type t3 = own "app@1/main/Cols" { c: columns t2 }
inst n0 = app@1/main/f [] []
"#;
    let body = |bound: &str, b1: &str| {
        format!(
            "{header}sig g0 = (&mut t3) -> ()
fn f0 = n0 g0 {{
  addr a0 = v0 field 0 seq {bound} : u64
  addr a1 = v0 field 0 deref field 1 index v2 : t1
b0(v0: ptr(place t3)):
  address a0
  v1: u64 = read a0
  v2: u64 = const 0
  v3: bool = lt v2, v1
  branch v3, b1, b2
b1:
{b1}  return
b2:
  return
}}
"
        )
    };
    let past_len = body("cap", "  address a1\n  drop a1 t1\n");
    let past_err =
        wf::module_with_budget(&load("past_len", &past_len), &DecodeBudget::built().debit())
            .expect_err("walk behind capacity only must be refused");
    assert!(
        matches!(past_err, Error::Invalid(ref s) if s.contains("not proven below carrier length or capacity")),
        "past_len: {past_err}"
    );
    let twice = body(
        "len",
        "  address a1\n  drop a1 t1\n  address a1\n  drop a1 t1\n",
    );
    assert_eq!(
        refusal("drop_twice", &twice),
        Err((RefusalKind::ElementHole, Some(1)))
    );
    let left_dead = body("len", "  address a1\n  drop a1 t1\n");
    assert_eq!(
        refusal("left_dead", &left_dead),
        Err((RefusalKind::ElementHole, Some(1)))
    );
    let popped = format!(
        "{header}sig g0 = (&mut t3) -> ()
fn f0 = n0 g0 {{
  slot s0 = t2
  addr a0 = v0 field 0 seq len : u64
  addr a1 = v0 : t3
  addr a2 = s0 : t2
b0(v0: ptr(place t3)):
  address a0
  v1: u64 = read a0
  v2: u64 = const 0
  v3: bool = lt v2, v1
  branch v3, b1, b2
b1:
  live s0
  address a1
  address a2
  seq_pop a1, a2
  drop a2 t2
  dead s0
  return
b2:
  return
}}
"
    );
    assert_eq!(refusal("popped", &popped), Ok(()));
    let rebuilt = format!(
        "{header}sig g0 = (&mut t3, u64, u64, &take t1) -> ()
fn f0 = n0 g0 {{
  addr a0 = v0 field 0 seq len : u64
  addr a1 = v0 field 0 deref field 0 index v1 : u64
  addr a2 = v0 field 0 deref field 1 index v1 : t1
  addr a3 = v0 field 0 deref field 0 index v2 : u64
  addr a4 = v3 : t1
b0(v0: ptr(place t3), v1: u64, v2: u64, v3: ptr(place t1)):
  address a0
  v4: u64 = read a0
  v5: bool = lt v1, v4
  v6: bool = lt v2, v4
  v7: bool = bitand v5, v6
  branch v7, b1, b2
b1:
  address a2
  drop a2 t1
  address a1
  store a1, v1
  address a4
  copy a2, a4, whole move
  return
b2:
  address a4
  drop a4 t1
  return
}}
"
    );
    assert_eq!(refusal("row_rebuilt", &rebuilt), Ok(()));
    let other_row = rebuilt.replace(
        "  address a1\n  store a1, v1\n",
        "  address a3\n  v8: u64 = read a3\n",
    );
    assert_eq!(
        refusal("other_row_in_hole", &other_row),
        Err((RefusalKind::ElementHole, Some(1)))
    );
}
