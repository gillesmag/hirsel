use super::*;

#[test]
fn frame_refunds_consume_only_the_admitted_charge() {
    let fixture = r#"core v1
sig g0 = () -> ()
inst n0 = p@0/m/f [] []
fn f0 = n0 g0 {
  slot s0 = u64
  slot s1 = u64
  addr a0 = s0 : u64
  addr a1 = s1 : u64
b0:
  live s0
  live s1
  address a0
  address a1
  v0: u64 = const 8
  v1: u64 = const 16
  v2: bool, v3: u64 = frame_admit a0 charge v0
  branch v2, b1, b3
b1:
  v4: bool, v5: u64 = frame_admit a0 charge v1 replace
  branch v4, b2, b2
b2:
  frame_refund a0
  return
b3:
  return
}
"#;
    let module = parse(fixture).unwrap();
    wf::module(&module).expect("either growth outcome leaves exactly one obligation");

    let wrong_amount = fixture.replace("frame_refund a0", "frame_refund v1");
    assert!(
        parse(&wrong_amount).is_err(),
        "a refund cannot name an amount"
    );

    for (refund, expected) in [
        ("", "exit loses a live frame obligation"),
        (
            "frame_refund a0\n  frame_refund a0",
            "refund requires a live frame obligation",
        ),
        ("frame_refund a1", "refund requires a live frame obligation"),
        (
            "step\n  frame_refund a0",
            "implicit failure loses a live frame obligation",
        ),
    ] {
        let malformed = parse(&fixture.replace("frame_refund a0", refund)).unwrap();
        let rejection = wf::module(&malformed).unwrap_err();
        assert!(rejection.contains(expected), "{rejection}");
    }
}

/// A last-holder or erased-payload drop can unwind the activation. Its
/// failure edge must refund bytes admitted for a live frame first.
#[test]
fn frame_obligations_require_refund_edges_for_nested_drop_failures() {
    for (field, fallible) in [
        ("rc t0", true),
        ("arc t0", true),
        ("shared t0", true),
        ("ownfn", true),
        ("held", true),
        ("rc t2", false),
        ("arc t2", false),
        ("shared t2", false),
    ] {
        let fixture = format!(
            r#"core v1
type t0 = resource "Fallible" drop f1 {{ value: u64 }}
type t1 = own "Holder" {{ inner: {field} }}
type t2 = own "Plain" {{ value: u64 }}
sig g0 = (&take t1) -> ()
sig g1 = (ptr) -> ()
inst n0 = p@0/m/drop_holder [] []
inst n1 = core@1/frame_test/Fallible.drop [] []
fn f0 = n0 g0 {{
  slot s0 = u64
  addr a0 = s0 : u64
  addr a1 = v0 : t1
b0(v0: ptr):
  live s0
  address a0
  address a1
  v1: u64 = const 8
  v2: bool, v3: u64 = frame_admit a0 charge v1
  branch v2, b1, b3
b1:
  drop a1 t1 fail b2
  frame_refund a0
  return
b2:
  frame_refund a0
  propagate
b3:
  drop a1 t1
  return
}}
fn f1 = n1 g1 {{
b0(v0: ptr):
  raise unwrap
}}
"#,
        );
        let explicit = parse(&fixture).unwrap();
        wf::module(&explicit).unwrap_or_else(|error| panic!("{field}: {error}"));
        let implicit = fixture
            .replace("drop a1 t1 fail b2", "drop a1 t1")
            .replace("b2:\n  frame_refund a0\n  propagate\n", "")
            .replace("b3", "b2");
        let implicit = parse(&implicit).unwrap();
        let checked = wf::module(&implicit);
        if fallible {
            let error = checked.expect_err(field);
            assert!(
                error.contains("implicit failure loses a live frame obligation"),
                "{field}: {error}"
            );
        } else {
            checked.unwrap_or_else(|error| panic!("{field}: {error}"));
        }
    }
}
