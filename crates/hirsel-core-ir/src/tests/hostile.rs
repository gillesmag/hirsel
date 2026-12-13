mod texts;

use super::*;
use hirsel_core_ids::DefPath;
use hirsel_core_layout::{Carried, FieldTy, FuncRef};
use texts::*;

fn body(m: &mut Module) -> &mut Body {
    m.functions[0].body.as_mut().unwrap()
}

fn address(base: AddressBase, ty: PlaceTy) -> AddressInfo {
    AddressInfo {
        base,
        steps: PoolRange::EMPTY,
        ty,
    }
}

const U64: Ty = Ty::Scalar(Scalar::U64);

const ARITH: &str = include_str!("../../samples/arith.core");
const CALLS: &str = include_str!("../../samples/calls.core");
const CLOSURE: &str = include_str!("../../samples/closure-chain.core");
const COMPARE: &str = include_str!("../../samples/compare-convert.core");
const COUNTED: &str = include_str!("../../samples/counted.core");
const KERNEL: &str = include_str!("../../samples/finalizer.core");
const SEQUENCES: &str = include_str!("../../samples/sequences.core");
const SLOTS: &str = include_str!("../../samples/slots.core");
const STEPS: &str = include_str!("../../samples/steps.core");
const STRINGS: &str = include_str!("../../samples/strings.core");
const VARIANTS: &str = include_str!("../../samples/variants.core");

fn find(m: &mut Module, pick: impl Fn(&Body, &Inst) -> bool) -> (&mut Body, usize) {
    for b in m.functions.iter_mut().filter_map(|f| f.body.as_mut()) {
        if let Some(i) = b.insts.iter().position(|x| pick(b, x)) {
            return (b, i);
        }
    }
    panic!("the sample has no such instruction")
}

macro_rules! first {
    ($m:expr, $b:ident, $pat:pat => $then:expr) => {
        first!($m, $b, |_, _| true, $pat => $then)
    };
    ($m:expr, $b:ident, $when:expr, $pat:pat => $then:expr) => {{
        #[allow(unused_variables)]
        let pick = |b: &Body, x: &Inst| matches!(x, $pat) && $when(b, x);
        let ($b, i) = find($m, pick);
        let mut x = $b.insts[i].clone();
        #[allow(unused_variables)]
        let () = if let $pat = &mut x {
            $then;
        };
        $b.insts[i] = x;
    }};
}

mod walks;

fn fresh(b: &mut Body, ty: Ty) -> ValueId {
    b.values.push(ty);
    ValueId(b.values.len() as u32 - 1)
}

fn ptr(m: &mut Module, p: Pointee) -> Ty {
    Ty::Ptr(m.intern_pointee(p))
}

fn prepend(m: &mut Module, inst: Inst) {
    let b = body(m);
    let at = b.blocks[0].insts.start;
    b.insts.insert(at as usize, inst);
    b.inst_anchors.insert(at as usize, None);
    for (k, block) in b.blocks.iter_mut().enumerate() {
        if k == 0 {
            block.insts.len += 1;
        } else if block.insts.start >= at {
            block.insts.start += 1;
        }
    }
}

fn int(b: &Body, v: ValueId) -> bool {
    b.values[v.index()].int().is_some()
}

const F32: Ty = Ty::Scalar(Scalar::F32);
const BOOL: Ty = Ty::Scalar(Scalar::Bool);
const NO_STORAGE: Pointee = Pointee::Token(TokenKind::NoStorage);

const MUTATIONS: &[(&str, &str, fn(&mut Module))] = &[
    ("no entry block", BRANCH, |m| body(m).blocks.clear()),
    ("terminators not parallel to blocks", BRANCH, |m| {
        body(m).terminators.pop();
    }),
    ("anchors not parallel to instructions", BRANCH, |m| {
        body(m).inst_anchors.push(None)
    }),
    ("bad anchor", BRANCH, |m| {
        let item = ItemId(m.items.len() as u32);
        body(m).blocks[0].anchor = Some(Anchor {
            item,
            start: 0,
            end: 0,
        })
    }),
    (
        "b1: a decision without an anchored branch or switch",
        BRANCH,
        |m| body(m).blocks[1].decision = true,
    ),
    ("slot of unknown type", BRANCH, |m| {
        let t = TypeId(m.types.len() as u32);
        body(m).slots.push(PlaceTy::Declared(t))
    }),
    ("slot of unknown pointee", BRANCH, |m| {
        let p = PtRef(m.pointees.len() as u32);
        body(m).slots.push(PlaceTy::Value(Ty::Ptr(p)))
    }),
    ("v2: unknown pointee p", BRANCH, |m| {
        let p = PtRef(m.pointees.len() as u32);
        body(m).values.push(Ty::Ptr(p))
    }),
    ("a0: unknown type t", BRANCH, |m| {
        let t = TypeId(m.types.len() as u32);
        let a = address(AddressBase::Value(ValueId(0)), PlaceTy::Declared(t));
        body(m).addresses.push(a)
    }),
    ("a0: unknown pointee p", BRANCH, |m| {
        let p = PtRef(m.pointees.len() as u32);
        let a = address(AddressBase::Value(ValueId(0)), PlaceTy::Value(Ty::Ptr(p)));
        body(m).addresses.push(a)
    }),
    ("a0: unknown slot", BRANCH, |m| {
        let a = address(AddressBase::Slot(SlotId(0)), PlaceTy::Value(U64));
        body(m).addresses.push(a)
    }),
    ("a0: base is not a pointer", BRANCH, |m| {
        let a = address(AddressBase::Value(ValueId(0)), PlaceTy::Value(U64));
        body(m).addresses.push(a)
    }),
    ("a0: base address must come first", BRANCH, |m| {
        let a = address(AddressBase::Address(AddressId(0)), PlaceTy::Value(U64));
        body(m).addresses.push(a)
    }),
    ("b1: instructions not contiguous", BRANCH, |m| {
        body(m).blocks[1].insts.start = 1
    }),
    ("b0: switch on a non-integer", BRANCH, |m| {
        let b = body(m);
        let Terminator::Branch { condition, yes, .. } = b.terminators[0] else {
            unreachable!()
        };
        b.terminators[0] = Terminator::Switch {
            value: condition,
            arms: PoolRange::EMPTY,
            otherwise: yes,
        };
    }),
    ("b0: duplicate arm", BRANCH, |m| {
        let b = body(m);
        let Terminator::Branch { yes, no, .. } = b.terminators[0] else {
            unreachable!()
        };
        let arms = [
            SwitchArm {
                value: 1,
                edge: yes,
            },
            SwitchArm { value: 1, edge: no },
        ];
        let arms = PoolRange::push(&mut b.pools.arms, arms);
        b.terminators[0] = Terminator::Switch {
            value: ValueId(0),
            arms,
            otherwise: yes,
        };
    }),
    ("arms out of pool", BRANCH, |m| {
        let b = body(m);
        let Terminator::Branch { yes, .. } = b.terminators[0] else {
            unreachable!()
        };
        b.terminators[0] = Terminator::Switch {
            value: ValueId(0),
            arms: PoolRange::new(0, 1),
            otherwise: yes,
        };
    }),
    ("b1: a never function returns", BRANCH, |m| {
        m.signatures[0].results.clear();
        m.signatures[0].never = true;
    }),
    ("instructions outside every block", BRANCH, |m| {
        let b = body(m);
        b.insts.push(Inst::LoopIteration);
        b.inst_anchors.push(None);
    }),
    ("v2 defined 0 times", BRANCH, |m| body(m).values.push(U64)),
    ("b9 out of range", BRANCH, |m| {
        body(m).edges[0].target = BlockId(9)
    }),
    ("edge to b1: v1 has the wrong type", JUMP, |m| {
        let b = body(m);
        let args = PoolRange::push(&mut b.pools.values, [ValueId(1)]);
        b.edges[0].args = args;
    }),
    (
        "failure block on an operation that cannot fail",
        ARITH,
        |m| {
            let float = |b: &Body, x: &Inst| matches!(x, Inst::Binary { left, .. } if b.values[left.index()].is_float());
            first!(m, b, float, Inst::Binary { fail, .. } => *fail = Some(BlockId(0)))
        },
    ),
    (
        "t9999 out of range",
        COUNTED,
        |m| first!(m, b, Inst::Drop { ty, .. } => *ty = TypeId(9999)),
    ),
    (
        "is not Scalar(U32)",
        VARIANTS,
        |m| first!(m, b, Inst::Case { result, .. } => b.values[result.index()] = U64),
    ),
    ("case requires a declared variant payload", VARIANTS, |m| {
        first!(m, b, Inst::Case { address, .. } => {
            let a = &mut b.addresses[address.index()];
            let PlaceTy::Declared(t) = a.ty else { unreachable!() };
            a.ty = PlaceTy::Declared(TypeId(u32::from(t.0 == 0)));
        })
    }),
    (
        "bad layout constant",
        CLOSURE,
        |m| first!(m, b, Inst::LayoutConst { result, .. } => b.values[result.index()] = Ty::Scalar(Scalar::U32)),
    ),
    ("bad static read", ARITH, |m| {
        let result = fresh(body(m), U64);
        prepend(
            m,
            Inst::ReadStatic {
                result,
                data: StaticId(9999),
            },
        );
    }),
    (
        "bad function reference",
        CLOSURE,
        |m| first!(m, b, Inst::FunctionRef { function, .. } => *function = FuncId(2)),
    ),
    ("unknown type", ARITH, |m| {
        let result = fresh(body(m), U64);
        let ty = TypeId(9999);
        prepend(
            m,
            Inst::CompactWidth {
                result,
                word: ValueId(0),
                ty,
            },
        );
    }),
    (
        "unary result type",
        ARITH,
        |m| first!(m, b, Inst::Unary { result, .. } => b.values[result.index()] = Ty::Scalar(Scalar::I64)),
    ),
    (
        "Not on Scalar(I8)",
        ARITH,
        |m| first!(m, b, Inst::Unary { op, .. } => *op = UnaryOp::Not),
    ),
    ("MinNumber on Scalar(I32)", ARITH, |m| {
        let integer = |b: &Body, x: &Inst| matches!(x, Inst::Binary { left, .. } if int(b, *left));
        first!(m, b, integer, Inst::Binary { op, .. } => *op = BinaryOp::MinNumber)
    }),
    ("Sqrt on Scalar(", ARITH, |m| {
        let integer =
            |b: &Body, x: &Inst| matches!(x, Inst::ScalarUnary { operand, .. } if int(b, *operand));
        first!(m, b, integer, Inst::ScalarUnary { op, .. } => *op = ScalarUnaryOp::Sqrt)
    }),
    (
        "compare types",
        COMPARE,
        |m| first!(m, b, Inst::Compare { result, .. } => b.values[result.index()] = U64),
    ),
    ("ordered pointer compare", COUNTED, |m| {
        let pointers = |b: &Body, x: &Inst| matches!(x, Inst::Compare { left, .. } if matches!(b.values[left.index()], Ty::Ptr(_)));
        first!(m, b, pointers, Inst::Compare { op, .. } => *op = CompareOp::Lt)
    }),
    (
        "div is checked only",
        ARITH,
        |m| first!(m, b, Inst::IntArith { op, .. } => *op = ArithOp::Div),
    ),
    (
        "checked flag is not bool",
        ARITH,
        |m| first!(m, b, Inst::IntArith { flag: Some(flag), .. } => b.values[flag.index()] = U64),
    ),
    (
        "int arith types",
        ARITH,
        |m| first!(m, b, Inst::IntArith { result, .. } => b.values[result.index()] = Ty::Scalar(Scalar::I64)),
    ),
    (
        "flag iff checked",
        ARITH,
        |m| first!(m, b, Inst::IntArith { flag: None, mode, .. } => *mode = ArithMode::Checked),
    ),
    (
        "mul_add types",
        ARITH,
        |m| first!(m, b, Inst::MulAdd { result, .. } => b.values[result.index()] = F32),
    ),
    (
        "a9999 out of range",
        SLOTS,
        |m| first!(m, b, Inst::Address { address, .. } => *address = AddressId(9999)),
    ),
    (
        "store type",
        SLOTS,
        |m| first!(m, b, Inst::Store { value, .. } => *value = fresh(b, F32)),
    ),
    (
        "unknown slot",
        SLOTS,
        |m| first!(m, b, Inst::StorageLive { slot } => *slot = SlotId(9999)),
    ),
    (
        "mask field outside its word",
        SLOTS,
        |m| first!(m, b, Inst::UpdateMask { field, .. } => *field = 999),
    ),
    (
        "payer-entry output requires a region allocation",
        COUNTED,
        |m| first!(m, b, Inst::Alloc { region_entry, .. } => *region_entry = Some(fresh(b, U64))),
    ),
    ("resource allocation has a fixed charge", COUNTED, |m| {
        first!(m, b, Inst::Alloc { kind, overflow, .. } => {
            *kind = AllocKind::Resource { grant: 0, ty: TypeRef(0) };
            *overflow = Some(fresh(b, BOOL));
        })
    }),
    (
        "lent frame bytes back only sequence storage",
        COUNTED,
        |m| first!(m, b, Inst::Alloc { place, .. } => *place = AllocPlace::LentFrame(AddressId(0))),
    ),
    ("is not an own block's edge", COUNTED, |m| {
        first!(m, b, Inst::Alloc { kind, .. } => {
            *kind = AllocKind::Own { edge: std::sync::Arc::new(FieldTy::Scalar(Scalar::U64)) }
        })
    }),
    (
        "is not an own record",
        CLOSURE,
        |m| first!(m, b, Inst::Alloc { kind: AllocKind::Environment { ty }, .. } => *ty = TypeRef(9999)),
    ),
    (
        "alloc result pointee does not match kind",
        COUNTED,
        |m| first!(m, b, Inst::Alloc { result, .. } => b.values[result.index()] = Ty::Ptr(PtRef(0))),
    ),
    (
        "alignment is not a power of two",
        COUNTED,
        |m| first!(m, b, Inst::Alloc { align, .. } => *align = 3),
    ),
    ("free requires a block pointer", COUNTED, |m| {
        let t = ptr(m, Pointee::Place(PlaceTy::Value(U64)));
        first!(m, b, Inst::Free { block, .. } => *block = fresh(b, t))
    }),
    (
        "copy whole: incompatible places",
        COUNTED,
        |m| first!(m, b, Inst::Copy { from, .. } => *from = AddressId(0)),
    ),
    ("copy elements: element types differ", COUNTED, |m| {
        first!(m, b, Inst::Copy { from, len, .. } => {
            *from = AddressId(0);
            *len = CopyLen::Elements(fresh(b, U64));
        })
    }),
    (
        "copy elements requires indexed array or storage places",
        COUNTED,
        |m| first!(m, b, Inst::Copy { len, .. } => *len = CopyLen::Elements(fresh(b, U64))),
    ),
    (
        "move elements requires a plain element type",
        COUNTED,
        |m| {
            let (b, i) = find(m, |_, x| matches!(x, Inst::Copy { .. }));
            let Inst::Copy { to, from, .. } = b.insts[i] else {
                unreachable!()
            };
            let len = CopyLen::Elements(fresh(b, U64));
            b.insts[i] = Inst::Move { to, from, len };
        },
    ),
    (
        "set_case 99 of",
        VARIANTS,
        |m| first!(m, b, Inst::SetCase { case, .. } => *case = 99),
    ),
    ("region_open must produce a region token", SEQUENCES, |m| {
        let t = ptr(m, NO_STORAGE);
        first!(m, b, Inst::RegionOpen { result } => b.values[result.index()] = t)
    }),
    ("region_close requires a region token", SEQUENCES, |m| {
        let t = ptr(m, NO_STORAGE);
        first!(m, b, Inst::RegionClose { region } => *region = fresh(b, t))
    }),
    ("trim requires a storage or node pointer", SEQUENCES, |m| {
        let t = ptr(m, NO_STORAGE);
        first!(m, b, Inst::Trim { block, .. } => *block = fresh(b, t))
    }),
    ("trim requires a region token", SEQUENCES, |m| {
        let t = ptr(m, NO_STORAGE);
        first!(m, b, Inst::Trim { region, .. } => *region = fresh(b, t))
    }),
    ("pointer result pointee does not match", KERNEL, |m| {
        let t = ptr(m, NO_STORAGE);
        first!(m, b, Inst::Pointer { result, .. } => b.values[result.index()] = t)
    }),
    ("unknown builtin use", ARITH, |m| {
        let definition = DefPath::from_full("p@0/m/f").unwrap();
        prepend(m, Inst::BuiltinUse { definition });
    }),
    ("prefetch requires a pointer", ARITH, |m| {
        let (data, offset) = (ValueId(0), ValueId(0));
        prepend(m, Inst::Prefetch { data, offset });
    }),
    (
        "drop of a place of another type",
        COUNTED,
        |m| first!(m, b, Inst::Drop { ty, .. } => *ty = TypeId(u32::from(ty.0 == 0))),
    ),
    (
        "share requires matching counted node",
        COUNTED,
        |m| first!(m, b, Inst::Share { kind, .. } => *kind = flip(*kind)),
    ),
    (
        "release requires matching counted node",
        COUNTED,
        |m| first!(m, b, Inst::Release { kind, .. } => *kind = flip(*kind)),
    ),
    (
        "try_unwrap requires matching counted node",
        COUNTED,
        |m| first!(m, b, Inst::TryUnwrap { kind, .. } => *kind = flip(*kind)),
    ),
    (
        "closure code signature g3 does not match g1",
        CLOSURE,
        |m| {
            let mut g = m.signatures[1].clone();
            g.results.clear();
            m.signatures.push(g);
            let t = ptr(m, Pointee::Function(SigId(3)));
            first!(m, b, Inst::Closure { code, .. } => *code = fresh(b, t))
        },
    ),
    (
        "g1: callable signature must take ptr(token env) first",
        CLOSURE,
        |m| m.signatures[1].params[0] = Param::Value(BOOL),
    ),
    ("b4: a step handler entered normally", STEPS, |m| {
        let b = m.functions[1].body.as_mut().unwrap();
        let e = b.edges.iter_mut().find(|e| e.target == BlockId(3)).unwrap();
        e.target = BlockId(4);
    }),
    ("b4: step catch branches on another value", STEPS, |m| {
        let b = m.functions[1].body.as_mut().unwrap();
        let Terminator::Branch { condition, .. } = &mut b.terminators[4] else {
            unreachable!()
        };
        *condition = ValueId(4);
    }),
    ("carrier target is not a carrier place", CLOSURE, |m| {
        let (b, i) = find(m, |_, x| matches!(x, Inst::Closure { .. }));
        let Inst::Closure { to, .. } = b.insts[i] else {
            unreachable!()
        };
        b.insts[i] = Inst::Carrier {
            to,
            kind: CarrierKind::Empty,
        };
    }),
    (
        "carrier map_strong_empty requires a map target",
        STRINGS,
        |m| first!(m, b, Inst::Carrier { kind, .. } => *kind = CarrierKind::MapStrongEmpty),
    ),
    (
        "carrier block pointee does not match target",
        STRINGS,
        |m| {
            let t = ptr(m, NO_STORAGE);
            first!(m, b, Inst::Carrier { kind, .. } => {
                let (block, len, capacity) = (fresh(b, t), fresh(b, U64), fresh(b, U64));
                *kind = CarrierKind::Block { block, len, capacity };
            })
        },
    ),
    (
        "carrier slice source does not match target element type",
        STRINGS,
        |m| {
            first!(m, b, Inst::Carrier { kind, .. } => {
                let (lo, hi) = (fresh(b, U64), fresh(b, U64));
                *kind = CarrierKind::Slice { from: AddressId(0), lo, hi };
            })
        },
    ),
    (
        "carrier static length exceeds static d0",
        STRINGS,
        |m| first!(m, b, Inst::Carrier { kind: CarrierKind::Static { len, .. }, .. } => *len = 1000),
    ),
    (
        "carrier static_computed requires seq u8",
        KERNEL,
        |m| first!(m, b, Inst::Carrier { kind, .. } => *kind = CarrierKind::StaticComputed { data: StaticId(0) }),
    ),
    (
        "d0: carrier static_computed requires computed static",
        STRINGS,
        |m| first!(m, b, Inst::Carrier { kind, .. } => *kind = CarrierKind::StaticComputed { data: StaticId(0) }),
    ),
    ("carrier descriptor requires seq u8", KERNEL, |m| {
        first!(m, b, Inst::Carrier { kind, .. } => {
            *kind = CarrierKind::DescriptorIdentity { descriptor: fresh(b, U64) }
        })
    }),
    (
        "carrier descriptor requires a descriptor pointer",
        STRINGS,
        |m| {
            let t = ptr(m, NO_STORAGE);
            first!(m, b, Inst::Carrier { kind, .. } => {
                *kind = CarrierKind::DescriptorRevision { descriptor: fresh(b, t) }
            })
        },
    ),
    (
        "carrier map_groups requires seq u8",
        KERNEL,
        |m| first!(m, b, Inst::Carrier { to, kind } => *kind = CarrierKind::MapGroups { from: *to }),
    ),
    (
        "carrier map_groups source is not a map place",
        STRINGS,
        |m| first!(m, b, Inst::Carrier { to, kind } => *kind = CarrierKind::MapGroups { from: *to }),
    ),
    (
        "carrier frozen_view requires seq u8",
        KERNEL,
        |m| first!(m, b, Inst::Carrier { to, kind } => *kind = CarrierKind::FrozenView { from: *to }),
    ),
    (
        "carrier frozen_view source is not a frozen_bytes place",
        STRINGS,
        |m| first!(m, b, Inst::Carrier { to, kind } => *kind = CarrierKind::FrozenView { from: *to }),
    ),
    ("direct call through another signature", CALLS, |m| {
        let n = m.signatures.len() as u32;
        first!(m, b, Inst::Call { call } => {
            let s = &mut b.calls[call.index()].signature;
            *s = SigId((s.0 + 1) % n);
        })
    }),
    (
        "pack_export callee must be a pack_entry of its signature",
        CALLS,
        |m| {
            let s = m.functions[0].signature;
            let t = ptr(m, Pointee::Function(s));
            first!(m, b, Inst::Call { call } => {
                let callee = Callee::PackExport(fresh(b, t));
            let site = &mut b.calls[call.index()];
            (site.callee, site.signature) = (callee, s);
            })
        },
    ),
    (
        "pack_export call must have empty immediate results",
        CALLS,
        |m| {
            let yields = |c: &CallSite| c.results.len > 0 && matches!(c.callee, Callee::Direct(_));
            let (f, k) = (m.functions.iter().enumerate())
                .find_map(|(f, x)| Some((f, x.body.as_ref()?.calls.iter().position(yields)?)))
                .unwrap();
            let b = m.functions[f].body.as_ref().unwrap();
            let t = ptr(m, Pointee::PackEntry(b.calls[k].signature));
            let b = m.functions[f].body.as_mut().unwrap();
            b.calls[k].callee = Callee::PackExport(fresh(b, t));
        },
    ),
    (
        "call closure requires an ownfn or scopedfn of signature g0",
        CLOSURE,
        |m| {
            let call = closure_call(m, SigId(0));
            prepend(m, call);
        },
    ),
    (
        "g1: closure signature must take ptr(token env) first",
        CLOSURE,
        |m| {
            m.signatures[1].params[0] = Param::Value(BOOL);
            let call = closure_call(m, SigId(1));
            prepend(m, call);
        },
    ),
    ("glue worklist frame must be a scoped row", COUNTED, |m| {
        let quiet = |b: &Body, x: &Inst| matches!(x, Inst::Call { call } if b.calls[call.index()].fail.is_none());
        first!(m, b, quiet, Inst::Call { call } => {
            b.calls[call.index()].callee = Callee::Runtime(RtOp::GluePush { frame: TypeId(0) })
        })
    }),
    ("call arity", CALLS, |m| {
        let argued = |b: &Body, x: &Inst| matches!(x, Inst::Call { call } if b.calls[call.index()].args.len > 0);
        first!(m, b, argued, Inst::Call { call } => b.calls[call.index()].args.len -= 1)
    }),
    ("call results differ from the signature", CALLS, |m| {
        let results = |b: &Body, x: &Inst| matches!(x, Inst::Call { call } if b.calls[call.index()].results.len > 0);
        first!(m, b, results, Inst::Call { call } => {
            let r = b.pools.values[b.calls[call.index()].results.start as usize];
            b.values[r.index()] = F32;
        })
    }),
    ("t0: static pointee p", STRINGS, |m| {
        let t = ptr(m, Pointee::Static(StaticId(0)));
        row(m, 0).carried = Carried::Value(t);
    }),
    (
        "t2: finalizer signature does not match (&mut t2) -> ()",
        KERNEL,
        |m| row(m, 2).finalizer = Some(FuncRef(0)),
    ),
    (
        "t3: clone body signature does not match (&view t3, &mut t3) -> ()",
        KERNEL,
        |m| row(m, 3).clone = Some(FuncRef(1)),
    ),
    ("t0: a clone body sits on an own row", KERNEL, |m| {
        let arg = |loan| Param::Address {
            place: PlaceTy::Declared(TypeId(0)),
            loan,
        };
        let mut g = m.signatures[3].clone();
        g.params = vec![arg(Loan::View), arg(Loan::Mut)];
        m.signatures.push(g);
        let mut f = m.functions[0].clone();
        (f.body, f.signature) = (None, SigId(m.signatures.len() as u32 - 1));
        m.functions.push(f);
        row(m, 0).clone = Some(FuncRef(m.functions.len() as u32 - 1));
    }),
    (
        "t3: codec maker must return its codec and take no arguments",
        KERNEL,
        |m| row(m, 3).codec = Some(FuncRef(0)),
    ),
    ("f0: unknown instance", BRANCH, |m| {
        m.functions[0].instance = InstanceId(9999)
    }),
    ("f0: unknown signature", BRANCH, |m| {
        m.functions[0].signature = SigId(9999)
    }),
    ("f0: `std.codec.of` is never an instance", BRANCH, |m| {
        m.instances[0].definition = DefPath::from_full("std@1/codec/of").unwrap();
        m.instances[0].arguments = vec![TypeId(0)];
    }),
    ("f0: a failure point anchored in core", CORE_ANCHOR, |_| ()),
    (
        "carrier column field 1 type does not match target",
        COLUMNS,
        |_| (),
    ),
    ("carrier frame requires a seq target", COLUMNS, |m| {
        first!(m, b, Inst::Carrier { to, kind } => {
            let (len, capacity) = (fresh(b, U64), fresh(b, U64));
            *kind = CarrierKind::Frame { storage: *to, len, capacity };
            *to = AddressId(1);
        })
    }),
    ("grow result pointee does not match carrier", COLUMNS, |m| {
        let t = ptr(m, NO_STORAGE);
        grow(m, t, 8);
    }),
    ("alignment is not a power of two", COLUMNS, |m| {
        let seq = FieldTy::Seq(Box::new(FieldTy::Scalar(Scalar::U64)));
        let t = ptr(m, Pointee::Storage(seq));
        grow(m, t, 3);
    }),
    ("copy whole requires a fixed-size place", COLUMNS, |m| {
        let (b, i) = find(m, |_, x| matches!(x, Inst::Carrier { .. }));
        let (to, from) = (AddressId(2), AddressId(2));
        b.insts[i] = Inst::Copy {
            to,
            from,
            len: CopyLen::Whole,
            transfer: Transfer::Plain,
        };
    }),
    (
        "a1: a closed instruction on a place that is not a sequence, columns or map carrier",
        SEQ_OPS,
        |m| first!(m, b, Inst::SeqPush { carrier, .. } => *carrier = AddressId(1)),
    ),
    (
        "a0: not a place of a0's element type",
        SEQ_OPS,
        |m| first!(m, b, Inst::SeqPop { to, .. } => *to = AddressId(0)),
    ),
    (
        "exchange of places of two types (a0 and a2)",
        SEQ_OPS,
        |m| first!(m, b, Inst::Exchange { a, .. } => *a = AddressId(0)),
    ),
    (
        "a0: seq.truncate cleans its elements as t0, not their row",
        SEQ_NESTED_TRUNCATE,
        |_| (),
    ),
    ("exchange requires fixed-size places", COLUMNS, |m| {
        let (b, i) = find(m, |_, x| matches!(x, Inst::Carrier { .. }));
        b.insts[i] = Inst::Exchange {
            a: AddressId(2),
            b: AddressId(2),
        };
    }),
    (
        "a0: case of a scalar place",
        VARIANTS,
        |m| first!(m, b, Inst::Case { address, .. } => b.addresses[address.index()].ty = PlaceTy::Value(U64)),
    ),
    (
        "a2: compact variants are read through views",
        COLUMNS,
        |m| {
            let (b, i) = find(m, |_, x| matches!(x, Inst::Carrier { .. }));
            b.insts[i] = Inst::Case {
                result: fresh(b, Ty::Scalar(Scalar::U32)),
                address: AddressId(2),
            };
        },
    ),
    ("a0: case of a record", COLUMNS, |m| {
        let (b, i) = find(m, |_, x| matches!(x, Inst::Carrier { .. }));
        b.insts[i] = Inst::Case {
            result: fresh(b, Ty::Scalar(Scalar::U32)),
            address: AddressId(0),
        };
    }),
    ("b4: step catch must branch on its result", STEPS, |m| {
        let b = m.functions[1].body.as_mut().unwrap();
        let Terminator::Branch { yes, .. } = b.terminators[4] else {
            unreachable!()
        };
        b.terminators[4] = Terminator::Jump(yes);
    }),
    (
        "a0: closure target must be OwnFn or ScopedFn",
        COLUMNS,
        |m| {
            let (b, i) = find(m, |_, x| matches!(x, Inst::Carrier { .. }));
            let (code, env) = (fresh(b, U64), fresh(b, U64));
            b.insts[i] = Inst::Closure {
                to: AddressId(0),
                code,
                env,
            };
        },
    ),
    ("closure code must be a function pointer", CLOSURE, |m| {
        let t = ptr(m, NO_STORAGE);
        first!(m, b, Inst::Closure { code, .. } => *code = fresh(b, t))
    }),
    (
        "g3: closure code must take an environment pointer first",
        CLOSURE,
        |m| {
            let mut g = m.signatures[1].clone();
            g.params[0] = Param::Value(BOOL);
            m.signatures.push(g);
            let t = ptr(m, Pointee::Function(SigId(3)));
            first!(m, b, Inst::Closure { code, .. } => *code = fresh(b, t))
        },
    ),
    (
        "a2: grow of a place that is not a sequence carrier",
        COLUMNS,
        |m| {
            let t = ptr(m, NO_STORAGE);
            grow(m, t, 8);
            first!(m, b, Inst::Grow { carrier, .. } => *carrier = AddressId(2))
        },
    ),
    (
        "a3: carrier target is not a carrier place",
        COLUMNS,
        |m| first!(m, b, Inst::Carrier { to, .. } => *to = AddressId(3)),
    ),
    ("a1: carrier slice requires a seq target", COLUMNS, |m| {
        first!(m, b, Inst::Carrier { to, kind } => {
            let (lo, hi) = (fresh(b, U64), fresh(b, U64));
            (*to, *kind) = (AddressId(1), CarrierKind::Slice { from: AddressId(0), lo, hi });
        })
    }),
    (
        "a1: carrier column requires a seq target",
        COLUMNS,
        |m| first!(m, b, Inst::Carrier { to, .. } => *to = AddressId(1)),
    ),
    ("a1: carrier static requires a seq target", COLUMNS, |m| {
        first!(m, b, Inst::Carrier { to, kind } => {
            (*to, *kind) = (AddressId(1), CarrierKind::Static { data: StaticId(0), len: 0 });
        })
    }),
    (
        "a0: carrier column source is not a columns place",
        COLUMNS,
        |m| first!(m, b, Inst::Carrier { kind: CarrierKind::Column { from, .. }, .. } => *from = AddressId(0)),
    ),
    (
        "is not a pointer",
        COUNTED,
        |m| first!(m, b, Inst::Free { block, .. } => *block = fresh(b, U64)),
    ),
    ("a0: writes a read-only place", COUNTED_WORD, |_| ()),
    ("a0: writes a view parameter's place", VIEW_WRITE, |_| ()),
];

fn row(m: &mut Module, t: usize) -> &mut hirsel_core_layout::Shape {
    std::sync::Arc::make_mut(&mut m.types[t])
}

fn flip(k: Counted) -> Counted {
    match k {
        Counted::Rc => Counted::Arc,
        Counted::Arc => Counted::Rc,
    }
}

fn closure_call(m: &mut Module, s: SigId) -> Inst {
    let b = body(m);
    b.calls.push(CallSite {
        callee: Callee::Closure(AddressId(0)),
        signature: s,
        args: PoolRange::EMPTY,
        results: PoolRange::EMPTY,
        fail: None,
        cold: false,
    });
    Inst::Call {
        call: CallId(b.calls.len() as u32 - 1),
    }
}

fn grow(m: &mut Module, ty: Ty, align: u64) {
    let (b, i) = find(m, |_, x| matches!(x, Inst::Carrier { .. }));
    let [result, available, charge, capacity, moved, refund] =
        [ty, U64, U64, U64, U64, U64].map(|t| fresh(b, t));
    b.insts[i] = Inst::Grow {
        result,
        available,
        carrier: AddressId(0),
        charge,
        overflow: None,
        align,
        capacity,
        moved,
        refund,
    };
}

#[test]
pub(super) fn wf_refuses_each_hostile_module_by_the_rule_it_breaks() {
    let mut wrong = Vec::new();
    for &(why, text, mutate) in MUTATIONS.iter().chain(walks::MUTATIONS) {
        let mut module =
            parse(text).unwrap_or_else(|e| panic!("{why}: line {}: {}", e.line, e.message));
        let mutated =
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| mutate(&mut module)));
        match mutated.map(|()| wf::module(&module)) {
            Err(_) => wrong.push(format!("{why}: the mutation panicked")),
            Ok(Ok(())) => wrong.push(format!("{why}: accepted")),
            Ok(Err(err)) if !err.contains(why) => wrong.push(format!("{why}: {err}")),
            Ok(Err(_)) => {}
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
pub(super) fn constants_out_of_range_are_refused() {
    let m = |c: &str| {
        let t = format!(
            "core v1\nsig g0 = () -> (u8)\ninst n0 = p@0/m/f [] []\nfn f0 = n0 g0 {{\nb0:\n  v0: u8 = const {c}\n  return v0\n}}\n"
        );
        parse(&t)
    };
    assert!(m("255").is_ok());
    assert!(m("256").is_err());
    assert!(m("-1").is_err());
}
