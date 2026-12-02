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

/// A release partition has its own row table. Its resumed runtime calls must
/// use that table for task layout just as their signatures do for arguments.
#[test]
fn returnable_calls_use_the_partition_type_numbers() {
    struct Partition;
    impl renumber::Renumber for Partition {
        fn ty(&mut self, ty: TypeId) -> TypeId {
            TypeId(ty.0 - 9000)
        }
        fn signature(&mut self, s: SigId) -> SigId {
            s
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
