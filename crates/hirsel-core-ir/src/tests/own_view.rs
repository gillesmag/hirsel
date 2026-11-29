use super::*;

#[test]
fn ownership_refuses_to_drop_a_copy_of_a_view_payload() {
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
b0(v0: ptr):
  address a0
  v1: u32 = case a0
  v7: u32 = const 1
  v2: bool = eq v1, v7
  branch v2, b1, b3
b1:
  address a1
  v3: ptr = pointer a1
  address a2
  live s0
  address a3
  v4: u64 = held_size t2
  copy a3, a2, v4
  live s1
  address a4
  v5: bool = const true
  store a4, v5
  v6: ptr = pointer a3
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
    let actual = wf::own_flow::proof::view_fixture(&module);
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../proofs/core-ir/OwnSoundness/ViewFixture.lean"
    );
    let expected = std::fs::read_to_string(path).unwrap();
    assert!(
        actual == expected,
        "the Lean fixture must match the Rust projection:\n{actual}"
    );
}
