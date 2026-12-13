use super::*;

fn refused(text: &str, expected: &str) {
    let err = wf::module(&parse(text).unwrap()).expect_err(expected);
    assert!(err.contains(expected), "{err}");
}

fn accepted(text: &str) {
    wf::module(&parse(text).unwrap()).expect("control module is well formed");
}

#[test]
pub(super) fn lent_frame_capacity_is_bounded_by_the_frame_slot() {
    let lent = "core v1
type t0 = own \"FrameBytes\" { w: array 19 u64 }
type t1 = scoped \"Buf\" { items: seq u64 }
sig g0 = () -> ()
pointee p0 = storage seq u64
inst n0 = p@0/m/lent [] []
fn f0 = n0 g0 {
  slot s0 = t0
  addr a0 = s0 : t0
b0:
  live s0
  address a0
  v0: u64 = const CAP
  v1: u64 = const 128
  v2: ptr p0, v3: u64 = alloc for seq u64 capacity v0 align 8 charge v1 lent_frame a0
  dead s0
  return
}
";
    accepted(&lent.replace("CAP", "16"));
    refused(
        &lent.replace("CAP", "17"),
        "lent frame capacity v0 exceeds frame capacity 16",
    );
    refused(
        &lent.replace("CAP", "1000000"),
        "lent frame capacity v0 exceeds frame capacity 16",
    );
}

#[test]
pub(super) fn lent_frame_carrier_index_cannot_pass_the_slot() {
    let lent = "core v1
type t0 = own \"FrameBytes\" { w: array 19 u64 }
type t1 = scoped \"Buf\" { items: seq u64 }
sig g0 = (u64) -> ()
pointee p0 = storage seq u64
inst n0 = p@0/m/lent [] []
fn f0 = n0 g0 {
  slot s0 = t0
  slot s1 = t1
  addr a0 = s0 : t0
  addr a1 = s1 : t1
  addr a2 = s1 field 0 deref index v5 : u64
b0(v7: u64):
  live s0
  live s1
  address a0
  v0: u64 = const CAP
  v1: u64 = const 128
  v2: ptr p0, v3: u64 = alloc for seq u64 capacity v0 align 8 charge v1 lent_frame a0
  v4: ptr p0 = const 0x0
  v6: bool = ne v2, v4
  branch v6, b1, b2
b1:
  address a1
  carrier a1 block v2, v0, v0
  v5: u64 = const IDX
  address a2
  store a2, v7
  dead s1
  dead s0
  return
b2:
  dead s1
  dead s0
  return
}
";
    let control = lent.replace("CAP", "16").replace("IDX", "15");
    let err = wf::module(&parse(&control).unwrap())
        .err()
        .unwrap_or_default();
    assert!(!err.contains("frame capacity"), "{err}");
    let hostile = lent.replace("CAP", "1000000").replace("IDX", "999999");
    refused(&hostile, "lent frame capacity v0 exceeds frame capacity 16");
}

#[test]
pub(super) fn derived_address_keeps_the_byte_step_access_width() {
    let mut fields = String::new();
    for i in 0..100 {
        fields.push_str(&format!("{}f{i}: u64", if i == 0 { "" } else { ", " }));
    }
    let two_address = format!(
        "core v1
type t0 = own \"R\" {{ {fields} }}
type t1 = own \"Bytes\" {{ items: seq u8 }}
sig g0 = (&mut t1, u64, u64) -> ()
inst n0 = p@0/m/two [] []
fn f0 = n0 g0 {{
  addr a0 = v0 field 0 seq len : u64
  addr a1 = v0 field 0 deref byte v1 : t0
  addr a2 = a1 field FIELD : u64
b0(v0: ptr(place t1), v1: u64, v2: u64):
  address a0
  v3: u64 = read a0
  v4: u64 = const 800
  v5: u64 = add v1, v4 fail b3
  v6: bool = le v5, v3
  branch v6, b1, b2
b1:
  address a1
  address a2
  store a2, v2
  return
b2:
  return
b3:
  propagate
}}
"
    );
    accepted(&two_address.replace("FIELD", "99"));
    let unchecked = two_address
        .replace("v4: u64 = const 800", "v4: u64 = const 1")
        .replace("FIELD", "99");
    refused(
        &unchecked,
        "byte step v1 (size 800) not proven within carrier",
    );
}

#[test]
pub(super) fn descriptor_byte_steps_are_refused() {
    let read = "core v1
static d0 = align 1 hex 6964
sig g0 = (u64) -> (u64)
pointee p0 = descriptor g0
inst n0 = p@0/m/id [] []
inst n1 = p@0/m/peek [] []
fn f0 = n0 g0 {
b0(v0: u64):
  return v0
}
fn f1 = n1 g0 {
  addr a0 = v1 byte v0 : u64
b0(v0: u64):
  v1: ptr p0 = descriptor f0, d0
  address a0
  v2: u64 = read a0
  return v2
}
";
    refused(read, "byte step into a descriptor");
}

#[test]
pub(super) fn computed_static_byte_steps_are_refused() {
    let read = "core v1
static d0 = computed u64 p@0/m/K
sig g0 = (u64) -> (u64)
pointee p0 = static d0
inst n0 = p@0/m/peek [] []
fn f0 = n0 g0 {
  addr a0 = v1 byte v0 : u64
b0(v0: u64):
  v1: ptr p0 = static d0
  address a0
  v2: u64 = read a0
  return v2
}
";
    refused(read, "byte step into a computed static");
}

#[test]
pub(super) fn stores_through_a_static_carrier_are_refused() {
    let write = "core v1
type t0 = scoped \"Buf\" { items: seq u8 }
static d0 = align 1 hex 6869
sig g0 = () -> ()
inst n0 = p@0/m/poke [] []
fn f0 = n0 g0 {
  slot s0 = t0
  addr a0 = s0 : t0
  addr a1 = s0 field 0 deref byte v0 : u8
b0:
  live s0
  address a0
  carrier a0 static d0 len 2
  v0: u64 = const 0
  v1: u8 = const 7
  address a1
  ACCESS
  dead s0
  return
}
";
    accepted(&write.replace("ACCESS", "v2: u8 = read a1"));
    refused(
        &write.replace("ACCESS", "store a1, v1"),
        "writes read-only carrier storage",
    );
}

#[test]
pub(super) fn stores_through_a_slice_of_a_static_carrier_are_refused() {
    let write = "core v1
type t0 = scoped \"Buf\" { items: seq u8 }
static d0 = align 1 hex 6869
sig g0 = () -> ()
inst n0 = p@0/m/poke [] []
fn f0 = n0 g0 {
  slot s0 = t0
  slot s1 = t0
  addr a0 = s0 : t0
  addr a1 = s1 : t0
  addr a2 = s1 field 0 deref byte v0 : u8
b0:
  live s0
  live s1
  address a0
  carrier a0 static d0 len 2
  v0: u64 = const 0
  v1: u8 = const 7
  v2: u64 = const 2
  address a1
  carrier a1 slice a0, v0, v2
  address a2
  ACCESS
  dead s1
  dead s0
  return
}
";
    accepted(&write.replace("ACCESS", "v3: u8 = read a2"));
    refused(
        &write.replace("ACCESS", "store a2, v1"),
        "writes read-only carrier storage",
    );
}

#[test]
pub(super) fn stores_through_a_maybe_static_carrier_are_refused() {
    let write = "core v1
type t0 = scoped \"Buf\" { items: seq u8 }
static d0 = align 1 hex 6869
sig g0 = (bool) -> ()
pointee p0 = storage seq u8
inst n0 = p@0/m/poke [] []
fn f0 = n0 g0 {
  slot s0 = t0
  addr a0 = s0 : t0
  addr a1 = s0 field 0 deref byte v0 : u8
  addr a2 = s0 field 0 seq len : u64
b0(v9: bool):
  live s0
  address a0
  v0: u64 = const 0
  v1: u8 = const 7
  v2: u64 = const 2
  branch v9, b1, b2
b1:
  carrier a0 static d0 len 2
  jump b4
b2:
  v3: ptr p0, v4: u64 = alloc for seq u8 capacity v2 align 8 charge v2
  v5: ptr p0 = const 0x0
  v6: bool = ne v3, v5
  branch v6, b3, b7
b3:
  carrier a0 block v3, v2, v2
  jump b4
b4:
  address a2
  v7: u64 = read a2
  v8: bool = lt v0, v7
  branch v8, b5, b6
b5:
  address a1
  store a1, v1
  jump b6
b6:
  dead s0
  return
b7:
  dead s0
  raise unwrap
}
";
    refused(write, "writes read-only carrier storage");
}

#[test]
pub(super) fn length_read_before_a_shortening_store_does_not_bound_the_index() {
    let stale = "core v1
type t0 = own \"List\" { items: seq u64 }
sig g0 = (&mut t0, u64) -> (u64)
inst n0 = p@0/m/stale [] []
fn f0 = n0 g0 {
  addr a0 = v0 field 0 seq len : u64
  addr a1 = v0 field 0 deref index v1 : u64
b0(v0: ptr(place t0), v1: u64):
  address a0
  v2: u64 = read a0
  v3: bool = lt v1, v2
  branch v3, b1, b2
b1:
  v4: u64 = const 0
  store a0, v4
  address a1
  v5: u64 = read a1
  return v5
b2:
  v6: u64 = const 0
  return v6
}
";
    refused(stale, "not proven below carrier length or capacity");
}

#[test]
pub(super) fn length_read_before_grow_does_not_bound_the_index() {
    let stale = "core v1
type t0 = own \"List\" { items: seq u64 }
sig g0 = (&mut t0, u64, u64) -> (u64)
pointee p0 = storage seq u64
inst n0 = p@0/m/stale [] []
fn f0 = n0 g0 {
  addr a0 = v0 field 0 seq len : u64
  addr a1 = v0 field 0 deref index v1 : u64
  addr a2 = v0 : t0
b0(v0: ptr(place t0), v1: u64, v2: u64):
  address a0
  v3: u64 = read a0
  v4: bool = lt v1, v3
  branch v4, b1, b2
b1:
  GROW
  address a1
  v5: u64 = read a1
  return v5
b2:
  v6: u64 = const 0
  return v6
}
";
    accepted(&stale.replace("GROW", "v7: u64 = const 1\n  v8: u64 = const 2"));
    refused(
        &stale.replace(
            "GROW",
            "address a2\n  v7: ptr p0, v8: u64 = grow a2 align 8 charge v2 capacity v2 moved v3 refund v2",
        ),
        "not proven below carrier length or capacity",
    );
}

#[test]
pub(super) fn nested_carrier_length_fact_does_not_cross_row_indices() {
    let body = "core v1
type t0 = own \"List\" { items: seq u64 }
type t1 = own \"Rows\" { items: seq t0 }
sig g0 = (&view t1, u64, u64) -> (u64)
inst n0 = p@0/m/rows [] []
fn f0 = n0 g0 {
  addr a0 = v0 field 0 seq len : u64
  addr a1 = v0 field 0 deref index v1 field 0 seq len : u64
  addr a2 = v0 field 0 deref index ROW_IDX field 0 deref index v6 : u64
b0(v0: ptr(place t1), v1: u64, v2: u64):
  address a0
  v3: u64 = read a0
  v4: bool = lt v1, v3
  branch v4, b1, b4
b1:
  v5: bool = lt v2, v3
  branch v5, b2, b4
b2:
  v6: u64 = const 0
  address a1
  v7: u64 = read a1
  v8: bool = lt v6, v7
  branch v8, b3, b4
b3:
  address a2
  v9: u64 = read a2
  return v9
b4:
  v10: u64 = const 0
  return v10
}
";
    accepted(&body.replace("ROW_IDX", "v1"));
    refused(
        &body.replace("ROW_IDX", "v2"),
        "not proven below carrier length or capacity",
    );

    let via_ptr = "core v1
type t0 = own \"List\" { items: seq u64 }
type t1 = own \"Rows\" { items: seq t0 }
sig g0 = (&view t1, u64) -> (u64)
inst n0 = p@0/m/rows_ptr [] []
fn f0 = n0 g0 {
  addr a0 = v0 field 0 seq len : u64
  addr a1 = v0 field 0 deref index v1 : t0
  addr a2 = v4 field 0 seq len : u64
  addr a3 = v4 field 0 deref index v5 : u64
b0(v0: ptr(place t1), v1: u64):
  address a0
  v2: u64 = read a0
  v3: bool = lt v1, v2
  branch v3, b1, b3
b1:
  address a1
  v4: ptr(place t0) = pointer a1
  v5: u64 = const 0
  address a2
  v6: u64 = read a2
  v7: bool = lt v5, v6
  branch v7, b2, b3
b2:
  address a3
  v8: u64 = read a3
  return v8
b3:
  v9: u64 = const 0
  return v9
}
";
    accepted(via_ptr);

    let const_rows = "core v1
type t0 = own \"List\" { items: seq u64 }
type t1 = own \"Rows\" { items: seq t0 }
sig g0 = (&view t1) -> (u64)
inst n0 = p@0/m/const_rows [] []
fn f0 = n0 g0 {
  addr a0 = v0 field 0 seq len : u64
  addr a1 = v0 field 0 deref index v1 field 0 seq len : u64
  addr a2 = v0 field 0 deref index ROW_IDX field 0 deref index v1 : u64
b0(v0: ptr(place t1)):
  v1: u64 = const 0
  v2: u64 = const 1
  address a0
  v3: u64 = read a0
  v4: bool = lt v2, v3
  branch v4, b1, b3
b1:
  address a1
  v5: u64 = read a1
  v6: bool = lt v1, v5
  branch v6, b2, b3
b2:
  address a2
  v7: u64 = read a2
  return v7
b3:
  return v1
}
";
    accepted(&const_rows.replace("ROW_IDX", "v1"));
    refused(
        &const_rows.replace("ROW_IDX", "v2"),
        "not proven below carrier length or capacity",
    );
}

#[test]
pub(super) fn indexed_record_sibling_carriers_do_not_share_length_facts() {
    let body = "core v1
type t0 = own \"List\" { items: seq u64 }
type t1 = own \"Pair\" { xs: t0, ys: t0 }
type t2 = own \"Rows\" { items: seq t1 }
sig g0 = (&view t2, u64) -> (u64)
inst n0 = p@0/m/pair [] []
fn f0 = n0 g0 {
  addr a0 = v0 field 0 seq len : u64
  addr a1 = v0 field 0 deref index v1 field 0 field 0 seq len : u64
  addr a2 = v0 field 0 deref index v1 field READ_FIELD field 0 deref index v4 : u64
b0(v0: ptr(place t2), v1: u64):
  address a0
  v2: u64 = read a0
  v3: bool = lt v1, v2
  branch v3, b1, b3
b1:
  v4: u64 = const 0
  address a1
  v5: u64 = read a1
  v6: bool = lt v4, v5
  branch v6, b2, b3
b2:
  address a2
  v7: u64 = read a2
  return v7
b3:
  v8: u64 = const 0
  return v8
}
";
    accepted(&body.replace("READ_FIELD", "0"));
    refused(
        &body.replace("READ_FIELD", "1"),
        "not proven below carrier length or capacity",
    );
}

#[test]
pub(super) fn loop_rebound_row_index_forgets_element_must_facts() {
    let hostile_len = "core v1
type t0 = own \"List\" { items: seq u64 }
type t1 = own \"Rows\" { items: seq t0 }
sig g0 = (&view t1, u64) -> (u64)
inst n0 = p@0/m/loop_rows [] []
fn f0 = n0 g0 {
  addr a0 = v0 field 0 seq len : u64
  addr a1 = v0 field 0 deref index v1 field 0 seq len : u64
  addr a2 = v0 field 0 deref index v7 field 0 deref index v2 : u64
b0(v0: ptr(place t1), v1: u64):
  v2: u64 = const 0
  address a0
  v3: u64 = read a0
  v4: bool = lt v1, v3
  branch v4, b1, b4
b1:
  address a1
  v5: u64 = read a1
  v6: bool = lt v2, v5
  branch v6, b2(v1), b4
b2(v7: u64):
  step
  address a2
  v8: u64 = read a2
  v9: u64 = const 1
  v10: u64 = add v7, v9 fail b5
  v11: bool = lt v10, v3
  branch v11, b2(v10), b3
b3:
  return v8
b4:
  return v2
b5:
  propagate
}
";
    refused(hostile_len, "not proven below carrier length or capacity");

    let control_len = "core v1
type t0 = own \"List\" { items: seq u64 }
type t1 = own \"Rows\" { items: seq t0 }
sig g0 = (&view t1, u64) -> (u64)
inst n0 = p@0/m/loop_rows_ok [] []
fn f0 = n0 g0 {
  addr a0 = v0 field 0 seq len : u64
  addr a1 = v0 field 0 deref index v5 field 0 seq len : u64
  addr a2 = v0 field 0 deref index v5 field 0 deref index v2 : u64
b0(v0: ptr(place t1), v1: u64):
  v2: u64 = const 0
  address a0
  v3: u64 = read a0
  v4: bool = lt v1, v3
  branch v4, b1(v1), b4
b1(v5: u64):
  step
  address a1
  v6: u64 = read a1
  v7: bool = lt v2, v6
  branch v7, b2, b4
b2:
  address a2
  v8: u64 = read a2
  v9: u64 = const 1
  v10: u64 = add v5, v9 fail b5
  v11: bool = lt v10, v3
  branch v11, b1(v10), b3
b3:
  return v8
b4:
  return v2
b5:
  propagate
}
";
    accepted(control_len);

    let hostile_case = "core v1
type t0 = own \"Opt\" | None { } | Some { val: u64 }
type t1 = own \"Rows\" { items: seq t0 }
sig g0 = (&view t1, u64) -> (u64)
inst n0 = p@0/m/loop_opt [] []
fn f0 = n0 g0 {
  addr a0 = v0 field 0 seq len : u64
  addr a1 = v0 field 0 deref index v1 : t0
  addr a2 = v0 field 0 deref index v8 case 1 0 : u64
b0(v0: ptr(place t1), v1: u64):
  v2: u64 = const 0
  address a0
  v3: u64 = read a0
  v4: bool = lt v1, v3
  branch v4, b1, b4
b1:
  address a1
  v5: u32 = case a1
  v6: u32 = const 1
  v7: bool = eq v5, v6
  branch v7, b2(v1), b4
b2(v8: u64):
  step
  address a2
  v9: u64 = read a2
  v10: u64 = const 1
  v11: u64 = add v8, v10 fail b5
  v12: bool = lt v11, v3
  branch v12, b2(v11), b3
b3:
  return v9
b4:
  return v2
b5:
  propagate
}
";
    refused(hostile_case, "case_field 1 where the case is not known");
}

#[test]
pub(super) fn an_index_bound_proven_by_transitivity_holds_past_the_closure_cap() {
    let pad = 300;
    let params: String = (0..=pad).map(|i| format!(", v{}: u64", 3 + i)).collect();
    let guards: String = (1..=pad)
        .map(|i| {
            let (c, p) = (3 + pad + i, 3 + i);
            format!(
                "  v{c}: bool = lt v3, v{p}\n  branch v{c}, b{i}, b{}\nb{i}:\n",
                pad + 2
            )
        })
        .collect();
    let (v, ok, no) = (4 + 2 * pad, pad + 1, pad + 2);
    let body = |first: &str| {
        format!(
            "core v1
type t0 = own \"List\" {{ items: seq u64 }}
sig g0 = (&mut t0, u64, u64{tys}) -> (u64)
inst n0 = p@0/m/reverse [] []
fn f0 = n0 g0 {{
  addr a0 = v0 field 0 seq len : u64
  addr a1 = v0 field 0 deref index v1 : u64
b0(v0: ptr(place t0), v1: u64, v2: u64{params}):
{guards}  address a0
  v{v}: u64 = read a0
  v{}: bool = lt {first}
  v{}: bool = lt v2, v{v}
  v{}: bool = bitand v{}, v{}
  branch v{}, b{ok}, b{no}
b{ok}:
  address a1
  v{}: u64 = read a1
  return v{}
b{no}:
  v{}: u64 = const 0
  return v{}
}}
",
            v + 1,
            v + 2,
            v + 3,
            v + 1,
            v + 2,
            v + 3,
            v + 4,
            v + 4,
            v + 5,
            v + 5,
            tys = ", u64".repeat(pad + 1),
        )
    };
    accepted(&body("v1, v2"));
    refused(
        &body("v2, v1"),
        "not proven below carrier length or capacity",
    );
}

#[test]
pub(super) fn a_map_writes_its_groups_only_through_its_own_carrier() {
    let body = |bound: &str, view_of: &str, target: &str| {
        format!(
            "core v1
type t0 = own \"Map\" {{ m: map u64 u64 }}
type t1 = scoped \"Blob\" {{ data: view seq u8 }}
sig g0 = (&mut t0, &mut t0) -> ()
inst n0 = p@0/m/install [] []
fn f0 = n0 g0 {{
  slot s0 = t1
  addr a0 = v0 field 0 seq cap : u64
  addr a1 = {view_of} : t0
  addr a2 = s0 : t1
  addr a3 = s0 field 0 seq len : u64
  addr a4 = v0 field 0 deref field 2 byte v3 : u64
  addr a5 = s0 field 0 deref byte v3 : u64
b0(v0: ptr(place t0), v1: ptr(place t0)):
  live s0
  address a0
  v2: u64 = read a0
  address a1
  address a2
  carrier a2 map_groups a1
  address a3
  v3: u64 = const 0
  v4: u64 = read a3
  v5: u64 = const 8
  v6: bool = le v5, {bound}
  branch v6, b1, b2
b1:
  address {target}
  store {target}, v5
  jump b2
b2:
  dead s0
  return
}}
"
        )
    };
    accepted(&body("v4", "v0", "a4"));
    let unbound = "not proven within a map_groups view of the map's capacity";
    refused(&body("v2", "v0", "a4"), unbound);
    refused(&body("v4", "v1", "a4"), unbound);
    refused(&body("v4", "v0", "a5"), "writes read-only carrier storage");
}

#[test]
pub(super) fn writer_region_control_state_has_no_address() {
    let source = |declaration: &str, body: &str| {
        format!(
            r#"core v1
pointee p0 = writer indexed text
pointee p1 = token region
sig g0 = (own p0, borrow view p1) -> () keep (input 0 from region 1)
inst n0 = app@1/main/use_writer [] []
fn f0 = n0 g0 {{
{declaration}
b0(v0: ptr p0, v1: ptr p1):
{body}
  return
}}
"#
        )
    };
    accepted(&source("", ""));
    for projection in ["field 0", "byte v2"] {
        refused(
            &source(
                &format!("  addr a0 = v0 {projection} : u64"),
                "  v2: u64 = const 0\n  address a0\n  store a0, v2",
            ),
            "writer frame has no projectable storage",
        );
    }
    refused(
        &source("", "  v2: ptr p0 = const 0x0"),
        "a constant cannot introduce a writer",
    );
    refused(
        &source("", "").replace(" keep (input 0 from region 1)", ""),
        "requires exactly one region witness",
    );
    let valid = source("", "");
    refused(
        &valid.replace("sig g0", "pointee p2 = place ptr p0\nsig g0"),
        "a pointer to a writer slot cannot escape",
    );
    refused(
        &valid.replace("own p0", "&mut ptr p0"),
        "a writer requires a consuming parameter or a scoped loan",
    );
    refused(
        &valid.replace("-> ()", "-> (own p0)"),
        "a writer cannot leave its invocation",
    );
    refused(
        &source("", "  v2: bool = eq v0, v0"),
        "writer handle outside a writer operation",
    );
}

#[test]
fn writer_region_admission_checks_every_reachable_case() {
    let source = r#"core v1
type t0 = compact u16 "J" | Leaf { n: u8 } | More { children: indexed t0 }
pointee p0 = writer seqspan t0
pointee p1 = token region
sig g0 = (own p0, borrow view p1) -> () keep (input 0 from region 1)
inst n0 = app@1/main/use_writer [] []
fn f0 = n0 g0 {
b0(v0: ptr p0, v1: ptr p1):
  return
}
"#;
    accepted(source);
    refused(
        &source.replace("children: indexed t0", "previous: link t0"),
        "invalid writer element layout",
    );
}

#[test]
pub(super) fn writer_region_forwarding_preserves_the_loan_and_type() {
    let source = |mode: &str, witness: &str| {
        format!(
            r#"core v1
pointee p0 = writer indexed text
pointee p1 = token region
sig g0 = ({mode} p0, borrow view p1, bool, borrow view p1) -> () keep (input 0 from region 1)
sig g1 = (borrow mut p0, borrow view p1) -> () keep (input 0 from region 1)
inst n0 = app@1/main/forward [] []
inst n1 = app@1/main/use_writer [] []
fn f0 = n0 g0 {{
b0(v0: ptr p0, v1: ptr p1, v2: bool, v3: ptr p1):
  branch v2, b1(v0), b1(v0)
b1(v4: ptr p0):
  call f1 g1 (v4, {witness})
  return
}}
fn f1 = n1 g1 {{
b0(v0: ptr p0, v1: ptr p1):
  return
}}
"#
        )
    };
    accepted(&source("own", "v1"));
    refused(
        &source("own", "v3"),
        "the argument holds storage from a different region witness",
    );
    refused(
        &source("borrow view", "v1"),
        "a read loan cannot give mutable writer authority",
    );
    let exported = source("own", "v1").replace(
        "  call f1",
        "  v5: ptr(pack_entry g1) = const 0x0\n  call export.v5",
    );
    refused(&exported, "a writer requires a checked callee");
}
