use super::*;
use crate::capture::{self, Frame, Name};

#[test]
pub(super) fn capture_frame_homes_what_is_live_across_each_site() {
    let source = r#"core v1
sig g0 = (u64, u64) -> (u64, u64)
sig g1 = (u64) -> (u64)
inst n0 = p@0/m/f [] []
inst n1 = p@0/m/g [] []
fn f0 = n0 g0 {
  slot s0 = u64
  addr a0 = s0 : u64
b0(v0: u64, v1: u64):
  live s0
  address a0
  store a0, v0
  step
  v2: u64 = call f1 g1 (v1)
  v3: u64 = read a0
  dead s0
  return v2, v3
}
fn f1 = n1 g1 {
b0(v0: u64):
  return v0
}
"#;
    let mut module = load("capture", source);
    wf::module(&module).unwrap();
    let frames = capture::layout(&module).unwrap();
    assert_eq!(
        frames[0],
        Some(Frame {
            size: 40,
            values: [(ValueId(1), 16)].into(),
            addresses: [(AddressId(0), 24)].into(),
            slots: vec![Some(32)],
            sites: [
                (
                    3,
                    vec![Name::Value(ValueId(1)), Name::Address(AddressId(0))]
                ),
                (4, vec![Name::Address(AddressId(0))]),
            ]
            .into(),
        })
    );
    assert!(frames[1].as_ref().unwrap().sites.is_empty());

    capture::apply(&mut module).unwrap();
    let untouched = load("capture", source);
    assert_eq!(module.functions[1].body, untouched.functions[1].body);
    let symbols = capture::link_symbols(&module);
    let body = module.functions[0].body.as_ref().unwrap();
    let defined = |value: ValueId| {
        body.insts.iter().find(|inst| match **inst {
            Inst::Const { result, .. } | Inst::Pointer { result, .. } => result == value,
            _ => false,
        })
    };
    let pointer_of = |value: ValueId| match defined(value) {
        Some(&Inst::Pointer { address, .. }) => Some(address),
        _ => None,
    };
    let linked: Vec<(ValueId, &str)> = body
        .calls
        .iter()
        .filter_map(
            |call| match (call.callee, call.args.get(&body.pools.args)) {
                (Callee::Direct(f), Some(&[Arg::Value(frame)])) if f.index() >= 2 => {
                    Some((frame, symbols[f.index()].as_str()))
                }
                _ => None,
            },
        )
        .collect();
    let frame = linked[0].0;
    assert_eq!(
        linked,
        [(frame, capture::ENTER), (frame, capture::LEAVE)],
        "one link at entry and one unlink at the return"
    );
    let recipes = hirsel_core_layout::compute(&module.types).unwrap();
    let frame_ty = match body.values[frame.index()] {
        Ty::Ptr(pt) => match module.pointees[pt.index()] {
            Pointee::Place(PlaceTy::Declared(t)) => t,
            ref other => panic!("unexpected frame pointee {other:?}"),
        },
        other => panic!("unexpected frame type {other:?}"),
    };
    let frame_offsets = match &recipes[frame_ty.index()].layout {
        hirsel_core_layout::Layout::Fixed(fixed) => &fixed.offsets[0],
        other => panic!("unexpected frame layout {other:?}"),
    };
    let offset = |address: AddressId| {
        let mut info = &body.addresses[address.index()];
        loop {
            let AddressBase::Value(base) = info.base else {
                return None;
            };
            if base == frame {
                let &[Step::Field(field), ..] = info.steps.get(&body.pools.steps)? else {
                    return None;
                };
                return frame_offsets.get(field as usize).copied();
            }
            info = &body.addresses[pointer_of(base)?.index()];
        }
    };
    #[derive(Debug, Eq, PartialEq)]
    enum Stored {
        Const(u64),
        Value(ValueId),
        PointerOf(AddressId),
    }
    use Stored::*;
    let mut pending = vec![];
    let mut at_sites = vec![];
    for inst in &body.insts {
        match *inst {
            Inst::Store { address, value } => pending.push((
                offset(address).expect("every store of the body is into the frame"),
                match defined(value) {
                    Some(&Inst::Const { bits, .. }) => Const(bits),
                    Some(&Inst::Pointer { address, .. }) => PointerOf(address),
                    _ => Value(value),
                },
            )),
            Inst::Step { .. } => at_sites.push(std::mem::take(&mut pending)),
            Inst::Call { call } if body.calls[call.index()].callee == Callee::Direct(FuncId(1)) => {
                at_sites.push(std::mem::take(&mut pending))
            }
            _ => {}
        }
    }
    assert_eq!(
        at_sites,
        [
            vec![
                (32, Value(ValueId(0))),
                (0, Const(3)),
                (16, Value(ValueId(1))),
                (24, PointerOf(AddressId(0))),
            ],
            vec![(0, Const(4)), (24, PointerOf(AddressId(0)))],
        ]
    );
    wf::module(&module).unwrap();
}
