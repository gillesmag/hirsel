use super::*;
use crate::capture::{self, Frame, Name};

/// Bug caught: a value or address live across a site has no home, a home or
/// slot sits at another offset than [`capture::layout`] says, or the site
/// word names another instruction, so an image writer reads the wrong bytes.
///
/// Expected answers are read off `f0` by hand. Its instructions are numbered
/// 0 to 6; the sites are the `step` (3) and the call (4). After the `step`
/// the call still reads `v1` and the read still uses `a0`; `v0` was last used
/// by the store. After the call only `a0` is read again: `v2` is the call's
/// own result, defined by the site and not live across it. So the frame is
/// the site word at 0, the parent link at 8, `v1` at 16, `a0`'s pointer at
/// 24 and slot `s0` at 32, 40 bytes in all. `f1` has no site and keeps no
/// frame.
#[test]
fn capture_frame_homes_what_is_live_across_each_site() {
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
    // The frame is the one place whose pointer the linking calls take.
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
    // The frame offset a store writes at: its place is `frame` plus a
    // constant byte step, directly or through that place's pointer.
    let offset = |address: AddressId| {
        let mut info = &body.addresses[address.index()];
        loop {
            let AddressBase::Value(base) = info.base else {
                return None;
            };
            if base == frame {
                let &[Step::Byte(bytes)] = info.steps.get(&body.pools.steps)? else {
                    return None;
                };
                let Some(&Inst::Const { bits, .. }) = defined(bytes) else {
                    return None;
                };
                return Some(bits);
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
