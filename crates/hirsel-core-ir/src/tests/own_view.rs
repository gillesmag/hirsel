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

/// Bug (store's `bucket_cache_samples`): a value chosen among slots (one join) moves
/// into a second join with its drop flag cleared; cleanup drops the second, then the
/// first under the flag. The drop through the second marked the first dropped whatever
/// the flag, refusing the guarded drop. With the flag left set the value drops twice.
#[test]
fn a_drop_through_a_join_follows_the_flag_of_the_join_moved_into_it() {
    let body = |clear: &str| {
        format!(
            r#"core v1
type t0 = resource "p@0/m/R" drop f1 {{ id: u64 }}
sig g0 = (u64, ptr) -> (u64)
sig g1 = (ptr) -> ()
inst n0 = p@0/m/f [] []
inst n1 = p@0/m/R [] []
fn f0 = n0 g0 {{
  slot s0 = t0
  slot s1 = t0
  slot s2 = t0
  slot s3 = bool
  addr a0 = s0 : t0
  addr a1 = v1 : t0
  addr a2 = s1 : t0
  addr a3 = s2 : t0
  addr a4 = v4 : t0
  addr a5 = v6 : t0
  addr a6 = s3 : bool
b0(v0: u64, v1: ptr):
  v8: u64 = const 0
  v2: bool = eq v0, v8
  v7: u64 = held_size t0
  v9: bool = const true
  v10: bool = const false
  address a0
  address a1
  address a2
  address a3
  address a6
  branch v2, b1, b2
b1:
  live s0
  copy a0, a1, v7
  v3: ptr = pointer a0
  jump b3(v3)
b2:
  live s1
  copy a2, a1, v7
  v5: ptr = pointer a2
  jump b3(v5)
b3(v4: ptr):
  address a4
  live s3
  store a6, v9
  branch v2, b4, b5
b4:
{clear}  jump b6(v4)
b5:
  live s2
  copy a3, a1, v7
  v11: ptr = pointer a3
  jump b6(v11)
b6(v6: ptr):
  address a5
  drop a5 t0
  v12: bool = read a6
  branch v12, b7, b8
b7:
  drop a4 t0
  jump b8
b8:
  return v0
}}
fn f1 = n1 g1 extern
"#
        )
    };
    wf::module(&load("moved", &body("  store a6, v10\n"))).unwrap();
    let err = wf::module(&load("kept", &body(""))).unwrap_err();
    assert!(err.contains("may be dropped already"), "{err}");
}

/// Bug (6286): a drop through a join read the view-derived bit of every slot the join
/// names on any path, so a slot sharing its home with an earlier copy of a view
/// refused the drop of an owned value on the paths where the join is another slot.
/// The join's own bit is what its edges bound it to: bound to the view's copy, the
/// drop is still R3; with that slot rewritten by an owned value first, it is not.
#[test]
fn a_drop_through_a_join_reads_what_the_join_is_bound_to() {
    let body = |rewrite: &str| {
        format!(
            r#"core v1
type t0 = resource "p@0/m/Resource" {{ id: u64 }}
type t1 = own "p@0/m/Holder" {{ resource: t0 }}
sig g0 = (&view t1, ptr, u64) -> ()
inst n0 = p@0/m/consume [] []
fn f0 = n0 g0 {{
  slot s0 = t1
  slot s1 = t1
  addr a0 = v0 : t1
  addr a1 = v1 : t1
  addr a2 = s0 : t1
  addr a3 = s1 : t1
  addr a4 = v8 : t1
b0(v0: ptr, v1: ptr, v2: u64):
  address a0
  address a1
  address a2
  address a3
  v3: u64 = const 0
  v4: bool = eq v2, v3
  v5: u64 = held_size t1
  live s0
  copy a2, a0, v5
  branch v4, b1, b2
b1:
{rewrite}  v6: ptr = pointer a2
  jump b3(v6)
b2:
  live s1
  copy a3, a1, v5
  v7: ptr = pointer a3
  jump b3(v7)
b3(v8: ptr):
  address a4
  drop a4 t1
  return
}}
"#
        )
    };
    let error = wf::module(&load("bound", &body(""))).unwrap_err();
    assert!(
        error.contains("b3: a4: drops a view-derived place"),
        "{error}"
    );
    wf::module(&load("rewritten", &body("  copy a2, a1, v5\n"))).unwrap();
}
