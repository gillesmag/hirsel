use super::*;
use crate::decode::DecodeBudget;
use crate::wf::{Error, RefusalKind};

fn own_refusal(text: &str) -> Result<(), Option<RefusalKind>> {
    let m = parse(text).unwrap_or_else(|e| panic!("line {}: {}", e.line, e.message));
    match wf::module_with_budget(&m, &DecodeBudget::built().debit()) {
        Ok(()) => Ok(()),
        Err(Error::Own(refusal)) => Err(Some(refusal.kind)),
        Err(_) => Err(None),
    }
}

#[test]
pub(super) fn a_plain_copy_of_owning_bytes_is_refused() {
    let module = |transfer: &str, drops: &str| {
        format!(
            "core v1
type t0 = own \"app@1/main/Leaf\" {{ x: u64 }}
type t1 = own \"app@1/main/Holder\" {{ b: box t0 }}
sig g0 = (&take t1) -> ()
inst n0 = app@1/main/f [] []
fn f0 = n0 g0 {{
  slot s0 = t1
  addr a0 = v0 : t1
  addr a1 = s0 : t1
b0(v0: ptr(place t1)):
  live s0
  address a0
  address a1
  copy a1, a0, whole{transfer}
{drops}  dead s0
  return
}}
"
        )
    };
    let both = "  drop a0 t1\n  drop a1 t1\n";
    assert_eq!(
        own_refusal(&module("", both)),
        Err(Some(RefusalKind::OwningCopy))
    );
    assert_eq!(own_refusal(&module(" move", "  drop a1 t1\n")), Ok(()));
}

#[test]
pub(super) fn a_scoped_row_escapes_no_frame() {
    let module = |holder: &str| {
        format!(
            "core v1
type t0 = scoped \"app@1/main/View\" {{ p: ptr p0 }}
type t1 = {holder}
pointee p0 = place u64
sig g0 = () -> ()
inst n0 = app@1/main/f [] []
fn f0 = n0 g0 {{
b0:
  return
}}
"
        )
    };
    assert_eq!(
        own_refusal(&module("own \"app@1/main/Holder\" { b: box t0 }")),
        Err(Some(RefusalKind::ScopedEscape))
    );
    assert_eq!(
        own_refusal(&module("scoped \"app@1/main/Outer\" { v: t0 }")),
        Ok(())
    );
}

#[test]
pub(super) fn a_pointer_parameter_states_its_mode() {
    let text = "core v1
pointee p0 = place u64
sig g0 = (borrow view p0) -> ()
inst n0 = app@1/main/f [] []
fn f0 = n0 g0 extern
";
    let mut m = parse(text).unwrap();
    wf::module(&m).expect("a borrowed pointer parameter");
    let mut bare = m.clone();
    bare.signatures[0].params = vec![Param::Value(Ty::Ptr(PtRef(0)))];
    let err = wf::module(&bare).unwrap_err();
    assert!(err.contains("a pointer parameter states no mode"), "{err}");
    m.signatures[0].results = vec![Result_::Value(Ty::Ptr(PtRef(0)))];
    let err = wf::module(&m).unwrap_err();
    assert!(err.contains("a pointer result states no mode"), "{err}");
}

#[test]
pub(super) fn a_v10_body_is_not_read() {
    let v10 = [
        "484952424f4459000a00",
        "00010001000900000000",
        "010c61707040312f6d61696e2f66000000",
        "01000000010100010000",
        "0700000000000000",
        "0301000001000900000000",
    ]
    .concat();
    let bytes: Vec<u8> = (0..v10.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&v10[i..i + 2], 16).unwrap())
        .collect();
    let decoded = normal::decode(&bytes, &DecodeBudget::fixture().debit());
    assert_eq!(
        decoded.err(),
        Some(crate::decode::DecodeError::Unsupported(
            "code frame version"
        ))
    );
}

#[test]
pub(super) fn a_mut_carrier_has_one_holder() {
    let body = |dest: &str, src: &str, transfer: &str, refill: &str| {
        format!(
            r#"core v1
type t0 = scoped "Buf" {{ xs: mut seq u64 }}
type t1 = scoped "Win" {{ xs: view seq u64 }}
sig g0 = (&mut {src}, &mut {dest}) -> ()
inst n0 = app@1/main/f [] []
fn f0 = n0 g0 {{
  addr a0 = v0 : {src}
  addr a1 = v1 : {dest}
b0(v0: ptr(place {src}), v1: ptr(place {dest})):
  address a0
  address a1
  copy a1, a0, whole{transfer}
{refill}  return
}}
"#
        )
    };
    assert_eq!(
        own_refusal(&body("t0", "t0", "", "")),
        Err(Some(RefusalKind::OwningCopy))
    );
    let err = wf::module(&parse(&body("t0", "t0", " lend", "")).unwrap()).unwrap_err();
    assert!(
        err.contains("a region buffer can only be moved whole or lent as a view"),
        "{err}"
    );
    let err = wf::module(&parse(&body("t0", "t1", " lend", "")).unwrap()).unwrap_err();
    assert!(
        err.contains("a region buffer can only be moved whole or lent as a view"),
        "{err}"
    );
    let local_body = |dest: &str, transfer: &str| {
        format!(
            r#"core v1
type t0 = scoped "Buf" {{ xs: mut seq u8 }}
type t1 = scoped "Win" {{ xs: view seq u8 }}
sig g0 = () -> ()
inst n0 = app@1/main/f [] []
fn f0 = n0 g0 {{
  slot s0 = t0
  slot s1 = {dest}
  addr a0 = s0 : t0
  addr a1 = s1 : {dest}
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
  copy a1, a0, whole{transfer}
  region_close v1
  dead s1
  dead s0
  return
b2:
  region_close v1
  dead s1
  dead s0
  return
}}
"#
        )
    };
    assert_eq!(own_refusal(&local_body("t0", " move")), Ok(()));
    assert_eq!(own_refusal(&local_body("t1", " move")), Ok(()));
    assert_eq!(own_refusal(&local_body("t1", " lend")), Ok(()));
}

#[test]
pub(super) fn region_buffer_and_anchor_guards() {
    let slice_into_buf = r#"core v1
type t0 = scoped "Buf" { xs: mut seq u8 }
type t1 = own "List" { xs: seq u8 }
sig g0 = (&mut t0, &view t1) -> ()
inst n0 = app@1/main/f [] []
fn f0 = n0 g0 {
  addr a0 = v0 : t0
  addr a1 = v1 : t1
b0(v0: ptr(place t0), v1: ptr(place t1)):
  address a0
  address a1
  v2: u64 = const 0
  carrier a0 slice a1, v2, v2
  return
}
"#;
    let err = wf::module(&parse(slice_into_buf).unwrap()).unwrap_err();
    assert!(
        err.contains("a region buffer requires a region block or an empty install"),
        "{err}"
    );

    let take_buf_data = r#"core v1
type t0 = scoped "Buf" { xs: mut seq u8 }
sig g0 = (&mut t0) -> ()
inst n0 = app@1/main/f [] []
fn f0 = n0 g0 {
  addr a0 = v0 field 0 seq data : ptr(storage seq u8)
b0(v0: ptr(place t0)):
  address a0
  v1: ptr(storage seq u8) = take a0
  return
}
"#;
    assert_eq!(
        own_refusal(take_buf_data),
        Err(Some(RefusalKind::ForgedOwner))
    );

    let heap_into_buf = r#"core v1
type t0 = scoped "Buf" { xs: mut seq u8 }
sig g0 = (&mut t0) -> ()
inst n0 = app@1/main/f [] []
fn f0 = n0 g0 {
  addr a0 = v0 : t0
b0(v0: ptr(place t0)):
  address a0
  v1: u64 = const 8
  v2: ptr(storage seq u8), v3: u64 = alloc for seq u8 capacity v1 align 8 charge v1
  v4: ptr(storage seq u8) = const 0x0
  v5: bool = ne v2, v4
  branch v5, b1, b2
b1:
  carrier a0 block v2, v1, v1
  return
b2:
  return
}
"#;
    assert_eq!(
        own_refusal(heap_into_buf),
        Err(Some(RefusalKind::ForgedOwner))
    );

    let mut_call_through_view_capture = r#"core v1
type t0 = own "Item" { n: u64 }
pointee p0 = place t0
type t1 = scoped "Env" { item: view ptr p0 }
sig g0 = (&view t1) -> ()
sig g1 = (borrow mut p0) -> ()
inst n0 = app@1/main/f [] []
inst n1 = app@1/main/sink [] []
fn f0 = n0 g0 {
  addr a0 = v0 field 0 : ptr p0
b0(v0: ptr(place t1)):
  address a0
  v1: ptr p0 = read a0
  call f1 g1 (v1)
  return
}
fn f1 = n1 g1 extern
"#;
    assert_eq!(
        own_refusal(mut_call_through_view_capture),
        Err(Some(RefusalKind::WriteThroughShared))
    );

    let non_region_anchor = r#"core v1
type t0 = scoped "W" { xs: view seq u8 }
sig g0 = (u64) -> () dest t0 keep (result from region 0)
inst n0 = app@1/main/f [] []
fn f0 = n0 g0 extern
"#;
    assert_eq!(
        own_refusal(non_region_anchor),
        Err(Some(RefusalKind::BorrowEscape))
    );

    let bad_field_anchor = r#"core v1
type t0 = scoped "W" { xs: view seq u8 }
pointee p0 = token region
sig g0 = (borrow view p0) -> () dest t0 keep (result field 9 from region 0)
inst n0 = app@1/main/f [] []
fn f0 = n0 g0 extern
"#;
    assert_eq!(
        own_refusal(bad_field_anchor),
        Err(Some(RefusalKind::BorrowEscape))
    );

    let self_input_anchor = r#"core v1
pointee p0 = token region
sig g0 = (borrow view p0) -> () keep (input 0 from region 0)
inst n0 = app@1/main/f [] []
fn f0 = n0 g0 extern
"#;
    assert_eq!(
        own_refusal(self_input_anchor),
        Err(Some(RefusalKind::BorrowEscape))
    );

    let array_lend = |elem: &str| {
        format!(
            r#"core v1
type t0 = own "Row" {{ xs: array 2 {elem} }}
sig g0 = (&view t0) -> ()
sig g1 = (&mut t0) -> ()
inst n0 = app@1/main/f [] []
inst n1 = app@1/main/sink [] []
fn f0 = n0 g0 {{
  slot s0 = t0
  addr a0 = v0 : t0
  addr a1 = s0 : t0
b0(v0: ptr(place t0)):
  live s0
  address a0
  address a1
  copy a1, a0, whole lend
  call f1 g1 (&a1)
  dead s0
  return
}}
fn f1 = n1 g1 extern
"#
        )
    };
    assert_eq!(own_refusal(&array_lend("u64")), Ok(()));
    assert_eq!(
        own_refusal(&array_lend("seq u64")),
        Err(Some(RefusalKind::WriteThroughShared))
    );

    let scoped_drop = |owned_field: &str| {
        format!(
            r#"core v1
type t0 = own "List" {{ xs: seq u64 }}
type t1 = scoped "Req" {{ input: view seq u64, owned: seq u64 }}
sig g0 = (&view t0) -> ()
inst n0 = app@1/main/f [] []
fn f0 = n0 g0 {{
  slot s0 = t1
  addr a0 = v0 field 0 : t0
  addr a1 = s0 field 0 : t0
  addr a2 = s0 field 1 : t0
  addr a3 = s0 : t1
b0(v0: ptr(place t0)):
  live s0
  address a0
  address a1
  address a2
  address a3
  copy a1, a0, whole lend
  {owned_field}
  drop a3 t1
  dead s0
  return
}}
"#
        )
    };
    assert_eq!(own_refusal(&scoped_drop("carrier a2 empty")), Ok(()));
    assert_eq!(
        own_refusal(&scoped_drop("copy a2, a0, whole lend")),
        Err(Some(RefusalKind::WriteThroughShared))
    );
}

#[test]
fn view_capture_respects_holder_barrier_without_weakening_view_storage() {
    let cell_via_read = r#"core v1
type t0 = own "Leaf" { n: u64 }
type t1 = own "Cell" { node: box t0 }
pointee p0 = place t1
pointee p1 = node box t0
pointee p2 = place t0
type t2 = scoped "Env" { cell: view ptr p0 }
sig g0 = (&view t2) -> ()
sig g1 = (borrow mut p2) -> ()
inst n0 = app@1/main/f [] []
inst n1 = app@1/main/bump [] []
fn f0 = n0 g0 {
  addr a0 = v0 field 0 : ptr p0
  addr a1 = v1 field 0 : ptr p1
  addr a2 = v2 : t0
  addr a3 = v3 field 0 : u64
b0(v0: ptr(place t2)):
  address a0
  v1: ptr p0 = read a0
  address a1
  v2: ptr p1 = read a1
  address a2
  v3: ptr p2 = pointer a2
  address a3
  v4: u64 = const 7
  store a3, v4
  call f1 g1 (v3)
  return
}
fn f1 = n1 g1 extern
"#;
    assert_eq!(own_refusal(cell_via_read), Ok(()));

    let cell_via_deref = r#"core v1
type t0 = own "Leaf" { n: u64 }
type t1 = own "Cell" { node: box t0 }
pointee p0 = place t1
type t2 = scoped "Env" { cell: view ptr p0 }
sig g0 = (&view t2) -> ()
inst n0 = app@1/main/f [] []
fn f0 = n0 g0 {
  addr a0 = v0 field 0 : ptr p0
  addr a1 = v1 field 0 deref field 0 : u64
b0(v0: ptr(place t2)):
  address a0
  v1: ptr p0 = read a0
  address a1
  v2: u64 = const 9
  store a1, v2
  return
}
"#;
    assert_eq!(own_refusal(cell_via_deref), Ok(()));

    let overwrite_cell_holder_word = r#"core v1
type t0 = own "Leaf" { n: u64 }
type t1 = own "Cell" { node: box t0 }
pointee p0 = place t1
pointee p1 = node box t0
type t2 = scoped "Env" { cell: view ptr p0 }
sig g0 = (&view t2) -> ()
inst n0 = app@1/main/f [] []
fn f0 = n0 g0 {
  addr a0 = v0 field 0 : ptr p0
  addr a1 = v1 field 0 : ptr p1
b0(v0: ptr(place t2)):
  address a0
  v1: ptr p0 = read a0
  v2: ptr p1 = const 0x0
  address a1
  store a1, v2
  return
}
"#;
    assert_eq!(
        own_refusal(overwrite_cell_holder_word),
        Err(Some(RefusalKind::WriteThroughShared))
    );

    let spilled_capture_write = r#"core v1
type t0 = own "List" { xs: seq u64 }
pointee p0 = place t0
type t1 = scoped "Env" { xs: view ptr p0 }
sig g0 = (&view t1) -> ()
inst n0 = app@1/main/f [] []
fn f0 = n0 g0 {
  slot s0 = ptr p0
  slot s1 = ptr p0
  addr a0 = v0 field 0 : ptr p0
  addr a1 = s0 : ptr p0
  addr a2 = s1 : ptr p0
  addr a3 = v2 field 0 seq len : u64
  addr a4 = v2 field 0 deref index v3 : u64
b0(v0: ptr(place t1)):
  live s0
  live s1
  address a0
  v1: ptr p0 = read a0
  address a1
  store a1, v1
  address a2
  copy a2, a1, whole
  v2: ptr p0 = read a2
  v3: u64 = const 0
  address a3
  v4: u64 = read a3
  v5: bool = lt v3, v4
  branch v5, b1, b2
b1:
  address a4
  v6: u64 = const 1
  store a4, v6
  dead s1
  dead s0
  return
b2:
  dead s1
  dead s0
  return
}
"#;
    assert_eq!(
        own_refusal(spilled_capture_write),
        Err(Some(RefusalKind::WriteThroughShared))
    );

    let copied_capture_word_mut_call = r#"core v1
type t0 = own "Item" { n: u64 }
pointee p0 = place t0
type t1 = scoped "Env" { item: view ptr p0 }
sig g0 = (&view t1) -> ()
sig g1 = (borrow mut p0) -> ()
inst n0 = app@1/main/f [] []
inst n1 = app@1/main/sink [] []
fn f0 = n0 g0 {
  slot s0 = ptr p0
  addr a0 = v0 field 0 : ptr p0
  addr a1 = s0 : ptr p0
b0(v0: ptr(place t1)):
  live s0
  address a0
  address a1
  copy a1, a0, whole
  v1: ptr p0 = read a1
  call f1 g1 (v1)
  dead s0
  return
}
fn f1 = n1 g1 extern
"#;
    assert_eq!(
        own_refusal(copied_capture_word_mut_call),
        Err(Some(RefusalKind::WriteThroughShared))
    );

    let lent_view_pointer_write = r#"core v1
type t0 = scoped "View" { p: ptr p0 }
pointee p0 = place u64
sig g0 = (&view t0, u64) -> ()
inst n0 = app@1/main/f [] []
fn f0 = n0 g0 {
  slot s0 = t0
  addr a0 = v0 : t0
  addr a1 = s0 : t0
  addr a2 = s0 field 0 : ptr p0
  addr a3 = v2 : u64
b0(v0: ptr(place t0), v1: u64):
  live s0
  address a0
  address a1
  copy a1, a0, whole lend
  address a2
  v2: ptr p0 = read a2
  address a3
  store a3, v1
  dead s0
  return
}
"#;
    assert_eq!(
        own_refusal(lent_view_pointer_write),
        Err(Some(RefusalKind::WriteThroughShared))
    );
}
