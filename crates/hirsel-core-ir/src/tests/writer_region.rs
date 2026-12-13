use super::*;
use crate::decode::DecodeBudget;
use crate::wf::{Error, RefusalKind};

#[test]
pub(super) fn a_published_text_window_only_lends_read_access_to_its_bytes() {
    let source = r#"core v1
type t0 = own "Published" { value: locator text }
type t1 = scoped "Bytes" { data: view seq u8 }
sig g0 = (&view t0) -> ()
inst n0 = app@1/main/read [] []
fn f0 = n0 g0 {
  slot s0 = t1
  addr a0 = v0 : t0
  addr a1 = s0 : t1
  addr a2 = s0 field 0 seq len : u64
  addr a3 = s0 field 0 deref index v1 : u8
b0(v0: ptr(place t0)):
  live s0
  address a0
  address a1
  carrier a1 locator_window a0
  address a2
  v1: u64 = const 0
  v2: u64 = read a2
  v3: bool = lt v1, v2
  branch v3, b1, b2
b1:
  address a3
  v4: u8 = read a3
  jump b2
b2:
  dead s0
  return
}
"#;
    let checked =
        |text: &str| wf::module_with_budget(&parse(text).unwrap(), &DecodeBudget::built().debit());
    checked(source).unwrap();
    for (instruction, refusal) in [
        (
            "carrier a1 locator_window a1",
            "locator_window requires a compact locator",
        ),
        (
            "v5: u64 = locator_width a1",
            "locator metadata requires a compact locator",
        ),
    ] {
        let wrong_source = source.replace("carrier a1 locator_window a0", instruction);
        let err = checked(&wrong_source).unwrap_err();
        assert!(
            matches!(&err, Error::Invalid(why) if why.contains(refusal)),
            "{err}"
        );
    }
    let write = source.replace("  jump b2", "  store a3, v4\n  jump b2");
    let err = checked(&write).unwrap_err();
    assert!(
        matches!(&err, Error::Own(r) if r.kind == RefusalKind::WriteThroughShared && r.block == Some(1)),
        "{err}"
    );
    for (field, refusal) in [
        (
            "mut seq",
            "a region buffer requires a region block or an empty install",
        ),
        (
            "seq",
            "locator_window destination must be a read-only byte view",
        ),
    ] {
        let writable = source.replace("view seq", field);
        let err = checked(&writable).unwrap_err();
        assert!(
            matches!(&err, Error::Invalid(why) if why.contains(refusal)),
            "{err}"
        );
    }
}

#[test]
fn a_frozen_literal_checks_the_used_bytes_width_and_target_encoding() {
    fn module(ty: &str, data: &[u8], used: u64, width: u64, at: u64) -> Result<(), Error> {
        let bytes = [used.to_le_bytes().as_slice(), &width.to_le_bytes(), data].concat();
        let blob = hirsel_core_ids::hex::encode(&bytes);
        let source = format!(
            r#"core v1
type t0 = own "Value" {{ loc: locator {ty} }}
static d0 = align 8 hex {blob}
sig g0 = () -> (u64)
inst n0 = app@1/main/read [] []
fn f0 = n0 g0 {{
  slot s0 = t0
  addr a0 = s0 : t0
b0:
  live s0
  address a0
  carrier a0 static_locator d0 offset {at}
  v0: u64 = locator_width a0
  return v0
}}
"#
        );
        wf::module_with_budget(&parse(&source).unwrap(), &DecodeBudget::built().debit())
    }
    let text = [1, 0, b'A', 2, 0, b'B', b'C'];
    module("text", &text, 7, 2, 3).unwrap();
    let indexed = [2, 0, 3, 0, 0, 0, 0, 0, 0, 2, 0];
    let reject = |result| assert!(matches!(result, Err(Error::Invalid(_))), "{result:?}");
    reject(module("text", &text, 6, 2, 3));
    reject(module("text", &text, 8, 2, 3));
    reject(module("text", &text, 7, 3, 3));
    reject(module("text", &text, 7, 2, u64::MAX));
    reject(module("text", &[1, 0, 0xff], 3, 2, 0));
    reject(module("indexed text", &indexed, 11, 2, 0));
    let mut indexed = [2, 0, 6, 0, 1, 0, b'X', 1, 0, b'Y', 0, 0, 3, 0];
    module("indexed text", &indexed, 14, 2, 0).unwrap();
    indexed[12] = 2;
    reject(module("indexed text", &indexed, 14, 2, 0));
}

#[test]
fn writer_last_checks_the_region_and_element_at_the_call() {
    let source = include_str!("../../samples/writer-last.core");
    let checked =
        |text: &str| wf::module_with_budget(&parse(text).unwrap(), &DecodeBudget::built().debit());
    checked(source).unwrap();
    let distinct = source
        .replace("inst n0", "sig g1 = (borrow view p0, borrow view p1, borrow view p1) -> () dest t0 keep (result from region 1, input 0 from region 1)\ninst n0")
        .replace("fn f0 = n0 g0", "fn f0 = n0 g1")
        .replace("v2: ptr p1):", "v2: ptr p1, v3: ptr p1):")
        .replace("(&a0, v1, v2)", "(&a0, v1, v3)");
    let error = checked(&distinct).unwrap_err();
    assert!(
        matches!(error, Error::Own(ref r) if r.kind == RefusalKind::BorrowEscape),
        "{error}"
    );
    let other_element = source.replace("writer indexed text", "writer indexed u64");
    let error = checked(&other_element).unwrap_err();
    assert!(
        matches!(error, Error::Invalid(ref why) if why.contains("through another signature")),
        "{error}"
    );
}

#[test]
fn replacing_a_parent_locator_does_not_release_the_projected_regions_hold() {
    let source = include_str!("../../samples/clone-locator.core");
    let body = r#"
fn f0 = n0 g0 {
  slot s0 = t3
  slot s1 = t3
  slot s2 = t7
  addr a0 = s0 : t3
  addr a1 = s1 : t3
  addr a2 = s2 : t7
b0:
  live s0
  live s1
  live s2
  address a0
  address a1
  address a2
  carrier a0 static_locator d1 offset 5
  v0: ptr p0 = region_open
  call rt.clone_locator[t3] g2 (&a1, v0, &a0) fail b1
  call rt.locator_field[t3,t7] 0 0 g5 (&a2, &a1) fail b1
  carrier a1 static_locator d1 offset 5
  v1: u64 = locator_at a2
  region_close v0
  v2: u8 = const 0
  return v1, v1, v1, v2
b1:
  region_close v0
  propagate
}
"#;
    let (types_and_signatures, _) = source.split_once("inst n0 =").unwrap();
    let source = format!("{types_and_signatures}inst n0 = samples@0/field/replaced [] []\n{body}");
    let checked =
        |text| wf::module_with_budget(&parse(text).unwrap(), &DecodeBudget::built().debit());
    checked(&source).unwrap();
    let closed = source.replace(
        "  v1: u64 = locator_at a2\n  region_close v0",
        "  region_close v0\n  v1: u64 = locator_at a2",
    );
    let error = checked(&closed).unwrap_err();
    assert!(
        matches!(error, Error::Own(ref r) if r.kind == RefusalKind::StaleBorrow),
        "{error}"
    );
}
