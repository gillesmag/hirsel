use super::*;

fn element_access(row: &str, params: &str, entry: &str, setup: &str, base: &str) -> String {
    format!(
        r#"core v1
type t0 = {row}
sig g0 = ({params}) -> ()
inst n0 = core@1/list/f [] []
fn f0 = n0 g0 {{
  addr a0 = {base} field 0 seq len : u64
  addr a1 = {base} field 0 deref index v2 : u64
{setup}  v2: u64 = const 0
  address a0
  v3: u64 = read a0
  v4: bool = lt v2, v3
  branch v4, b1, b2
b1:
  address a1
  v5: u64 = read a1
  store a1, v5
  return
b2:
  return
}}
"#
    )
    .replace("ENTRY", entry)
}

const LIST: &str = r#"own "List" { items: seq u64 }"#;
const WINDOW: &str = r#"scoped "Window" { xs: view seq u64 }"#;
const BUFFER: &str = r#"scoped "Buffer" { xs: mut seq u64 }"#;
const ENTRY: &str = "b0(v0: ptr(place t0), v1: u64):\n";

#[test]
pub(in crate::tests) fn a_view_parameters_storage_is_not_written() {
    for row in [LIST, BUFFER] {
        let body = |loan| element_access(row, &format!("&{loan} t0, u64"), ENTRY, "ENTRY", "v0");
        assert_eq!(refusal("mut_list", &body("mut")), Ok(()));
        assert_eq!(
            refusal("view_list", &body("view")),
            Err((RefusalKind::WriteThroughShared, Some(1)))
        );
    }
}

#[test]
pub(in crate::tests) fn a_view_in_a_mut_place_is_not_written_through() {
    for (row, want) in [
        (WINDOW, Err((RefusalKind::WriteThroughShared, Some(1)))),
        (BUFFER, Ok(())),
    ] {
        let body = element_access(row, "&mut t0, u64", ENTRY, "ENTRY", "v0");
        assert_eq!(refusal("mutable_place", &body), want);
    }
}

#[test]
pub(in crate::tests) fn a_lend_copy_of_a_view_is_shared_until_it_is_refilled() {
    let source = |refill| {
        element_access(
            LIST,
            "&view t0, &mut t0",
            "b0(v0: ptr(place t0), v1: ptr(place t0)):\n",
            &format!(
                "  addr a2 = v0 : t0\n  addr a3 = v1 : t0\nENTRY  address a2\n  address a3\n  copy a3, a2, whole lend\n{refill}"
            ),
            "v1",
        )
    };
    assert_eq!(
        refusal("lent_list", &source("")),
        Err((RefusalKind::WriteThroughShared, Some(1)))
    );
    assert_eq!(
        refusal("replaced_list", &source("  carrier a3 empty\n")),
        Ok(())
    );
}

#[test]
pub(in crate::tests) fn a_sealed_blob_data_word_cannot_recover_write_authority() {
    let source = |storage, base, edit| {
        format!(
            r#"core v1
type t0 = scoped "Builder" {{ data: {storage} seq u8 }}
pointee p0 = storage seq u8
sig g0 = (&mut t0) -> ()
inst n0 = app@1/main/use_builder [] []
fn f0 = n0 g0 {{
  addr a0 = v0 field 0 seq data : ptr p0
  addr a1 = v0 field 0 seq len : u64
  addr a2 = {base} index v2 : u8
b0(v0: ptr(place t0)):
  address a0
  v1: ptr p0 = read a0
  address a1
  v2: u64 = const 0
  v3: u64 = read a1
  v4: bool = lt v2, v3
  branch v4, b1, b2
b1:
  address a2
  v5: u8 = read a2
{edit}  return
b2:
  return
}}
"#
        )
    };
    let store = "  store a2, v5\n";
    let carrier = "v0 field 0 deref";
    assert_eq!(refusal("frozen_read", &source("view", carrier, "")), Ok(()));
    assert_eq!(
        refusal("buffer_write", &source("mut", carrier, store)),
        Ok(())
    );
    assert_eq!(
        refusal("frozen_write", &source("view", carrier, store)),
        Err((RefusalKind::WriteThroughShared, Some(1)))
    );

    let raw = load("frozen_raw_write", &source("view", "v1", store));
    let error = wf::module_with_budget(&raw, &DecodeBudget::built().debit()).unwrap_err();
    assert!(matches!(error, Error::Invalid(ref why)
        if why.contains("a storage pointer is walked from its carrier")));
}
