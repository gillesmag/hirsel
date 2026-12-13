use super::*;

#[test]
pub(super) fn frame_refunds_consume_only_the_admitted_charge() {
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

/// A release partition has its own row table. Its resumed runtime calls must
/// use that table for task layout just as their signatures do for arguments.
#[test]
pub(super) fn returnable_calls_use_the_partition_type_numbers() {
    struct Partition;
    impl renumber::Renumber for Partition {
        fn ty(&mut self, ty: TypeId) -> TypeId {
            TypeId(ty.0 - 9000)
        }
        fn signature(&mut self, s: SigId) -> SigId {
            s
        }
        fn pointee(&mut self, p: PtId) -> PtId {
            p
        }
        fn function(&mut self, f: FuncId) -> FuncId {
            f
        }
        fn data(&mut self, s: StaticId) -> StaticId {
            s
        }
        fn item(&mut self, i: ItemId) -> ItemId {
            i
        }
    }
    let calls = |item: TypeId, r: TypeId| {
        [
            RtOp::Returnable(Wait::Join { r }),
            RtOp::Returnable(Wait::ConnSend { item }),
            RtOp::Returnable(Wait::ConnReceive { item }),
            RtOp::Returnable(Wait::Host(HostOp::SleepUntil)),
            RtOp::ReceiveRec { item },
            RtOp::Transfer { x: item, r },
            RtOp::FrameRecord(r),
        ]
    };
    let mut body = Body::default();
    for op in calls(TypeId(9347), TypeId(9001)) {
        body.calls.push(CallSite {
            callee: Callee::Runtime(op),
            signature: SigId(0),
            args: PoolRange::new(0, 0),
            results: PoolRange::new(0, 0),
            fail: None,
            cold: false,
        });
    }
    renumber::body(&mut Partition, &mut body);
    for (call, expected) in body.calls.iter().zip(calls(TypeId(347), TypeId(1))) {
        assert_eq!(call.callee, Callee::Runtime(expected));
    }
}

/// A last-holder or erased-payload drop can unwind the activation. Its
/// failure edge must refund bytes admitted for a live frame first. A truncate
/// cleans each cut element as that drop, so it fails exactly when the drop can:
/// a truncate of plain elements needs no failure edge.
#[test]
pub(super) fn frame_obligations_require_refund_edges_for_nested_drop_failures() {
    for (field, fallible) in [
        ("rc t0", true),
        ("arc t0", true),
        ("shared t0", true),
        ("ownfn g2", true),
        ("held", true),
        ("rc t2", false),
        ("arc t2", false),
        ("shared t2", false),
        ("array 0 ownfn g2", false),
    ] {
        // (parameter, its row, the cleanup of its place `a1`, and the release
        // on the path that admits nothing)
        for (mode, param, cleanup, release) in [
            ("take", "t1", "drop a1 t1", "\n  drop a1 t1"),
            ("mut", "t3", "seq_truncate a1, v4 t1", ""),
        ] {
            let fixture = format!(
                r#"core v1
type t0 = resource "Fallible" drop f1 {{ value: u64 }}
type t1 = own "Holder" {{ inner: {field} }}
type t2 = own "Plain" {{ value: u64 }}
type t3 = own "Holders" {{ items: seq t1 }}
sig g0 = (&{mode} {param}) -> ()
sig g1 = (borrow mut(node t0)) -> ()
sig g2 = (borrow view(token env)) -> ()
inst n0 = p@0/m/clean_holder [] []
inst n1 = core@1/frame_test/Fallible.drop [] []
fn f0 = n0 g0 {{
  slot s0 = u64
  addr a0 = s0 : u64
  addr a1 = v0 : {param}
b0(v0: ptr(place {param})):
  live s0
  address a0
  address a1
  v1: u64 = const 8
  v4: u64 = const 0
  v2: bool, v3: u64 = frame_admit a0 charge v1
  branch v2, b1, b3
b1:
  {cleanup} fail b2
  frame_refund a0
  return
b2:
  frame_refund a0
  propagate
b3:{release}
  return
}}
fn f1 = n1 g1 {{
b0(v0: ptr(node t0)):
  raise unwrap
}}
"#,
            );
            let explicit = parse(&fixture).unwrap();
            wf::module(&explicit).unwrap_or_else(|error| panic!("{cleanup} {field}: {error}"));
            let implicit = fixture
                .replace(" fail b2", "")
                .replace("b2:\n  frame_refund a0\n  propagate\n", "")
                .replace("b3", "b2");
            let implicit = parse(&implicit).unwrap();
            let checked = wf::module(&implicit);
            if fallible {
                let error = checked.expect_err(field);
                assert!(
                    error.contains("implicit failure loses a live frame obligation"),
                    "{cleanup} {field}: {error}"
                );
            } else {
                checked.unwrap_or_else(|error| panic!("{cleanup} {field}: {error}"));
            }
        }
    }
}
