use super::*;

const ADMISSION: &str = include_str!("../../../samples/admission.core");
const CLEANUP: &str = include_str!("../../../samples/cleanup.core");

fn step(m: &mut Module, pick: impl Fn(&Body, &Step) -> bool) -> (&mut Body, usize) {
    for b in m.functions.iter_mut().filter_map(|f| f.body.as_mut()) {
        if let Some(i) = b.pools.steps.iter().position(|s| pick(b, s)) {
            return (b, i);
        }
    }
    panic!("the sample has no such step")
}

fn set(b: &mut Body, v: ValueId, bits: u64) {
    for x in &mut b.insts {
        if let Inst::Const { result, bits: old } = x
            && *result == v
        {
            *old = bits;
            return;
        }
    }
    panic!("v{} is no constant", v.0)
}

fn pointee(m: &mut Module, p: Pointee) {
    m.pointees.push(p);
}

fn func(m: &mut Module, f: usize) -> &mut Body {
    m.functions[f].body.as_mut().unwrap()
}

fn walk(b: &mut Body, base: AddressBase, steps: &[Step], ty: PlaceTy) -> AddressId {
    let steps = PoolRange::push(&mut b.pools.steps, steps.iter().copied());
    b.addresses.push(AddressInfo { base, steps, ty });
    AddressId(b.addresses.len() as u32 - 1)
}

fn insert(b: &mut Body, of: usize, at: usize, inst: Inst) {
    let of = of as u32;
    let home = (b.blocks.iter())
        .position(|x| x.insts.start <= of && of < x.insts.start + x.insts.len)
        .unwrap();
    b.insts.insert(at, inst);
    b.inst_anchors.insert(at, None);
    for (k, x) in b.blocks.iter_mut().enumerate() {
        if k == home {
            x.insts.len += 1;
        } else if x.insts.start as usize >= at {
            x.insts.start += 1;
        }
    }
}

fn at(b: &Body, pick: impl Fn(&Inst) -> bool) -> usize {
    b.insts.iter().position(pick).unwrap()
}

fn place(m: &mut Module, to: AllocPlace) {
    first!(m, b, Inst::Alloc { place, .. } => *place = to)
}

fn stray(m: &mut Module) -> ValueId {
    let ty = ptr(m, NO_STORAGE);
    fresh(body(m), ty)
}

fn rebase(m: &mut Module, a: usize, s: u32, ty: PlaceTy) {
    let b = body(m);
    b.addresses[a].base = AddressBase::Slot(SlotId(s));
    b.addresses[a].ty = ty;
}

fn anchored(
    m: &mut Module,
    (params, results): (Vec<Param>, Vec<Result_>),
    dest: Option<TypeId>,
    anchors: &[(Option<u32>, u32)],
) {
    let mut s = Signature::new(params, results, dest);
    s.anchors = anchors
        .iter()
        .map(|&(into, from)| Kept {
            fields: vec![],
            into: into.map_or(Held::Result, Held::Param),
            from: crate::KeptFrom::Place(from),
        })
        .collect();
    m.signatures.push(s);
}

const PACKETS: &str = include_str!("../../../samples/packet-pointers.core");
const CUSTODY: &str = include_str!("../../../samples/custody.core");

pub(super) const MUTATIONS: &[(&str, &str, fn(&mut Module))] = &[
    ("index is not an integer", CLEANUP, |m| {
        let (b, i) = step(m, |_, s| matches!(s, Step::Index(_)));
        b.pools.steps[i] = Step::Index(fresh(b, BOOL));
    }),
    ("does not fit its type", ARITH, |m| {
        let result = fresh(body(m), BOOL);
        prepend(m, Inst::Const { result, bits: 2 });
    }),
    ("is a NaN other than the canonical one", ARITH, |m| {
        let result = fresh(body(m), Ty::Scalar(Scalar::F64));
        prepend(
            m,
            Inst::Const {
                result,
                bits: 0x7ff8_0000_0000_0001,
            },
        );
    }),
    ("unknown type", CALLS, |m| {
        let spawn = Some(SpawnTypes {
            x: TypeId(9999),
            r: TypeId(0),
        });
        first!(m, b, Inst::DescriptorRef { spawn: s, .. } => *s = spawn)
    }),
    (
        "bad descriptor reference",
        CALLS,
        |m| first!(m, b, Inst::DescriptorRef { identity, .. } => *identity = StaticId(9999)),
    ),
    ("unknown type", BRANCH, |m| {
        pointee(m, Pointee::Place(PlaceTy::Declared(TypeId(9999))))
    }),
    ("unknown pointee", BRANCH, |m| {
        pointee(m, Pointee::Place(PlaceTy::Value(Ty::Ptr(PtRef(9999)))))
    }),
    ("unknown env type", BRANCH, |m| {
        pointee(m, Pointee::Env(TypeId(9999)))
    }),
    ("invalid storage pointee form", BRANCH, |m| {
        pointee(m, Pointee::Storage(FieldTy::Scalar(Scalar::U64)))
    }),
    ("unknown static", BRANCH, |m| {
        pointee(m, Pointee::Static(StaticId(9999)))
    }),
    ("unknown signature", BRANCH, |m| {
        pointee(m, Pointee::Function(SigId(9999)))
    }),
    ("g0: unknown type", BRANCH, |m| {
        m.signatures[0].params.push(Param::Address {
            place: PlaceTy::Declared(TypeId(9999)),
            loan: Loan::View,
        })
    }),
    ("g0: unknown type", BRANCH, |m| {
        m.signatures[0].dest = Some(TypeId(9999))
    }),
    ("g0: a never signature has results", BRANCH, |m| {
        m.signatures[0].never = true
    }),
    (
        "assert operands need one scalar or declared type",
        CUSTODY,
        |m| {
            let b = m.functions.iter_mut().filter_map(|f| f.body.as_mut());
            for b in b {
                for t in &mut b.terminators {
                    if let Terminator::Raise {
                        cause: c @ RaiseCause::Fail(_),
                        ..
                    } = t
                    {
                        *c = RaiseCause::Assert {
                            text: AddressId(1),
                            left: AddressId(1),
                            right: AddressId(2),
                            op: CompareOp::Eq,
                        };
                        return;
                    }
                }
            }
        },
    ),
    ("unwrap needs a Result place", CUSTODY, |m| {
        let b = m.functions.iter_mut().filter_map(|f| f.body.as_mut());
        for b in b {
            for t in &mut b.terminators {
                if let Terminator::Raise {
                    cause: c @ RaiseCause::Fail(_),
                    ..
                } = t
                {
                    *c = RaiseCause::Unwrap(Some(AddressId(1)));
                    return;
                }
            }
        }
    }),
    (
        "vector operand types",
        PACKET,
        |m| first!(m, b, Inst::Simd { second, .. } => *second = Some(ValueId(0))),
    ),
    (
        "invalid vector shuffle",
        PACKETS,
        |m| first!(m, b, Inst::SimdShuffle { lanes, .. } => *lanes = LaneMap::Two([0, 1])),
    ),
    (
        "invalid vector index",
        PACKETS,
        |m| first!(m, b, Inst::SimdExtract { index, .. } => *index = 99),
    ),
    ("put_lanes operand types", PACKET, |m| {
        let b = body(m);
        b.addresses.push(address(
            AddressBase::Slot(SlotId(0)),
            PlaceTy::Declared(TypeId(0)),
        ));
        let a = AddressId(b.addresses.len() as u32 - 1);
        first!(m, b, Inst::PutLanes { to, .. } => *to = a)
    }),
    ("put_lanes count v2 exceeds vector byte size", PACKET, |m| {
        set(body(m), ValueId(2), 17)
    }),
    ("a0: put_lanes exceeds inline array length", PACKET, |m| {
        set(body(m), ValueId(1), 20)
    }),
    ("a1: put_lanes exceeds fixed place", PACKET, |m| {
        set(body(m), ValueId(9), 20)
    }),
    ("a2: simd load exceeds inline array length", PACKET, |m| {
        set(body(m), ValueId(10), 20)
    }),
    ("a3: simd load exceeds fixed place", PACKET, |m| {
        set(body(m), ValueId(11), 20)
    }),
    (
        "v7: simd load requires 16 bytes, pointer place has 1",
        PACKET,
        |m| {
            let load = |b: &Body, x: &Inst| matches!(x, Inst::Simd { first, .. } if matches!(b.values[first.index()], Ty::Ptr(_)));
            first!(m, b, load, Inst::Simd { first, .. } => *first = ValueId(7))
        },
    ),
    (
        "a0: byte step v0 not proven within inline byte array length 32",
        BYTES,
        |m| set(body(m), ValueId(0), 32),
    ),
    (
        "a1: byte step [40..41) touches non-plain or out-of-bounds bytes",
        BYTES,
        |m| set(body(m), ValueId(1), 40),
    ),
    ("a1: byte step into a non-plain place", BYTES, |m| {
        let ty = PlaceTy::Value(ptr(m, NO_STORAGE));
        body(m).addresses[1].ty = ty;
    }),
    (
        "copy elements v3 on a3 exceeds inline array length 32",
        BYTES,
        |m| set(body(m), ValueId(7), 20),
    ),
    (
        "a1: byte step v5 exceeds static d0 (5 bytes)",
        STATIC_STRING,
        |m| set(body(m), ValueId(5), 5),
    ),
    (
        "a1: non-plain byte step into static or descriptor",
        STATIC_STRING,
        |m| {
            let ty = PlaceTy::Value(ptr(m, NO_STORAGE));
            body(m).addresses[1].ty = ty;
        },
    ),
    (
        "carrier block len v4 exceeds static string length",
        STATIC_STRING,
        |m| first!(m, b, Inst::Carrier { kind: CarrierKind::Block { len, .. }, .. } => *len = ValueId(4)),
    ),
    (
        "carrier block capacity v4 exceeds static string length",
        STATIC_STRING,
        |m| first!(m, b, Inst::Carrier { kind: CarrierKind::Block { capacity, .. }, .. } => *capacity = ValueId(4)),
    ),
    (
        "carrier block len v5 not proven <= capacity v4",
        CUSTODY,
        |m| first!(m, b, Inst::Carrier { kind: CarrierKind::Block { len, .. }, .. } => *len = ValueId(5)),
    ),
    (
        "carrier block capacity v5 exceeds allocated bound",
        CUSTODY,
        |m| first!(m, b, Inst::Carrier { kind: CarrierKind::Block { capacity, .. }, .. } => *capacity = ValueId(5)),
    ),
    (
        "storage byte range from v3 not proven within carrier length or capacity",
        CUSTODY,
        |m| first!(m, b, Inst::Copy { len: CopyLen::Bytes(n), .. } => *n = ValueId(5)),
    ),
    (
        "carrier slice lo v2 not proven <= hi v0",
        SLICE,
        |m| first!(m, b, Inst::Carrier { kind: CarrierKind::Slice { lo, hi, .. }, .. } => std::mem::swap(lo, hi)),
    ),
    (
        "carrier slice hi v1 not proven <= source carrier len",
        SLICE,
        |m| first!(m, b, Inst::Carrier { kind: CarrierKind::Slice { hi, .. }, .. } => *hi = ValueId(1)),
    ),
    ("carrier slice hi v1 exceeds array length 2", SLICE, |m| {
        first!(m, b, Inst::Carrier { kind: CarrierKind::Slice { from, hi, .. }, .. } => {
            *from = AddressId(3);
            *hi = ValueId(1);
        })
    }),
    (
        "frame obligation must name a unique whole slot",
        FRAME,
        |m| {
            body(m).addresses[1].base = AddressBase::Slot(SlotId(0));
            let grow = |_: &Body, x: &Inst| matches!(x, Inst::FrameAdmit { replace: true, .. });
            first!(m, b, grow, Inst::FrameAdmit { storage, .. } => *storage = AddressId(1))
        },
    ),
    (
        "frame obligations require one lexical byte limit",
        FRAME,
        |m| {
            let b = body(m);
            let i = at(b, |x| matches!(x, Inst::FrameRefund { .. }));
            insert(b, i, i, Inst::LimitExit);
        },
    ),
    ("storage changes with a live frame obligation", FRAME, |m| {
        let b = body(m);
        let i = at(b, |x| matches!(x, Inst::FrameRefund { .. }));
        insert(b, i, i, Inst::StorageDead { slot: SlotId(0) });
    }),
    ("frame admission requires a vacant obligation", FRAME, |m| {
        let grow = |_: &Body, x: &Inst| matches!(x, Inst::FrameAdmit { replace: true, .. });
        first!(m, b, grow, Inst::FrameAdmit { replace, .. } => *replace = false)
    }),
    ("must immediately branch on its result", FRAME, |m| {
        let b = body(m);
        let i = at(b, |x| matches!(x, Inst::FrameAdmit { .. }));
        let result = fresh(b, U64);
        insert(b, i, i + 1, Inst::Const { result, bits: 0 });
    }),
    (
        "carrier frame requires an active frame obligation on a2",
        FRAME_CARRIER,
        |m| first!(m, b, Inst::Carrier { kind: CarrierKind::Frame { storage, .. }, .. } => *storage = AddressId(2)),
    ),
    (
        "carrier frame len v3 not proven <= capacity v4",
        FRAME_CARRIER,
        |m| set(body(m), ValueId(3), 20),
    ),
    (
        "carrier frame capacity v4 exceeds frame capacity 16",
        FRAME_CARRIER,
        |m| set(body(m), ValueId(4), 17),
    ),
    (
        "a1: carrier frame requires a plain element type",
        FRAME_CARRIER,
        |m| {
            let b = body(m);
            b.slots[1] = PlaceTy::Declared(TypeId(3));
            b.addresses[1].ty = PlaceTy::Declared(TypeId(3));
        },
    ),
    (
        "lent frame storage requires a plain element type",
        LENT,
        |m| {
            let elem = FieldTy::Seq(Box::new(FieldTy::Box(TypeRef(0))));
            let ty = ptr(m, Pointee::Storage(elem.clone()));
            body(m).values[2] = ty;
            let edge = std::sync::Arc::new(elem);
            first!(m, b, Inst::Alloc { kind: AllocKind::Own { edge: e }, .. } => *e = edge)
        },
    ),
    ("a1: frame storage must name a whole slot", LENT, |m| {
        place(m, AllocPlace::LentFrame(AddressId(1)))
    }),
    ("a0: frame storage slot must have a plain type", LENT, |m| {
        rebase(m, 0, 2, PlaceTy::Declared(TypeId(1)))
    }),
    ("a0: frame storage slot size 8 is smaller than", LENT, |m| {
        rebase(m, 0, 1, PlaceTy::Value(U64))
    }),
    ("a byte literal has a fixed charge", ADMISSION, |m| {
        let o = fresh(body(m), BOOL);
        first!(m, b, Inst::Alloc { place, overflow, .. } => {
            *place = AllocPlace::ConstantCharge;
            *overflow = Some(o);
        })
    }),
    (
        "byte backing requires a 4096-aligned byte sequence",
        ADMISSION,
        |m| place(m, AllocPlace::FileBuffer),
    ),
    (
        "alloc region operand must be a region token",
        ADMISSION,
        |m| {
            let v = stray(m);
            place(m, AllocPlace::Region(v))
        },
    ),
    (
        "alloc like operand must be a block pointer",
        ADMISSION,
        |m| {
            let v = stray(m);
            place(m, AllocPlace::Like(v))
        },
    ),
    (
        "byte backing partner must be byte storage",
        ADMISSION,
        |m| {
            let v = stray(m);
            place(m, AllocPlace::ByteTail(v))
        },
    ),
    ("a1: byte step into non-plain place", ADMISSION, |m| {
        let ty = PlaceTy::Value(ptr(m, NO_STORAGE));
        func(m, 2).addresses[1].ty = ty;
    }),
    ("byte step into non-plain place", CLEANUP, |m| {
        let ty = PlaceTy::Value(ptr(m, NO_STORAGE));
        let b = func(m, 7);
        let steps = [
            Step::Field(0),
            Step::Deref,
            Step::Field(2),
            Step::Byte(ValueId(1)),
        ];
        walk(b, AddressBase::Address(AddressId(0)), &steps, ty);
    }),
    ("map storage has only regions 0, 1, and 2", CLEANUP, |m| {
        let steps = [Step::Field(0), Step::Deref, Step::Field(3)];
        walk(
            func(m, 7),
            AddressBase::Address(AddressId(0)),
            &steps,
            PlaceTy::Value(U64),
        );
    }),
    ("map header index v2 not proven below 4", CLEANUP, |m| {
        let b = func(m, 7);
        let steps = [
            Step::Field(0),
            Step::Deref,
            Step::Field(1),
            Step::Index(ValueId(2)),
        ];
        let address = walk(
            b,
            AddressBase::Address(AddressId(0)),
            &steps,
            PlaceTy::Value(U64),
        );
        let i = at(b, |x| matches!(x, Inst::Carrier { .. }));
        let result = fresh(b, U64);
        insert(
            b,
            i,
            i + 1,
            Inst::Address {
                address,
                fail: None,
            },
        );
        insert(
            b,
            i,
            i + 2,
            Inst::Read {
                result,
                address,
                mode: ReadMode::Bits,
            },
        );
    }),
    (
        "map header access requires nonzero map capacity",
        CLEANUP,
        |m| {
            let b = func(m, 7);
            let steps = [
                Step::Field(0),
                Step::Deref,
                Step::Field(1),
                Step::Index(ValueId(1)),
            ];
            let address = walk(
                b,
                AddressBase::Address(AddressId(0)),
                &steps,
                PlaceTy::Value(U64),
            );
            let i = at(b, |x| matches!(x, Inst::Carrier { .. }));
            let Inst::Carrier {
                kind: CarrierKind::Block { len, capacity, .. },
                ..
            } = &mut b.insts[i]
            else {
                unreachable!()
            };
            (*len, *capacity) = (ValueId(1), ValueId(1));
            let result = fresh(b, U64);
            insert(
                b,
                i,
                i + 1,
                Inst::Address {
                    address,
                    fail: None,
                },
            );
            insert(
                b,
                i,
                i + 2,
                Inst::Read {
                    result,
                    address,
                    mode: ReadMode::Bits,
                },
            );
        },
    ),
    (
        "a seq word must be the last step of a carrier",
        COLUMNS,
        |m| {
            let steps = [Step::Field(0), Step::Seq(SeqWord::Len), Step::Deref];
            walk(
                body(m),
                AddressBase::Address(AddressId(0)),
                &steps,
                PlaceTy::Value(U64),
            );
        },
    ),
    ("typed as the word", COLUMNS, |m| {
        let steps = [Step::Field(0), Step::Seq(SeqWord::Len)];
        walk(
            body(m),
            AddressBase::Address(AddressId(0)),
            &steps,
            PlaceTy::Value(BOOL),
        );
    }),
    ("column region 9 out of range", COLUMNS, |m| {
        let steps = [Step::Field(0), Step::Deref, Step::Field(9)];
        walk(
            body(m),
            AddressBase::Address(AddressId(1)),
            &steps,
            PlaceTy::Value(U64),
        );
    }),
    ("read type: a0", PACKET, |m| body(m).values[4] = U64),
    ("anchors a result with no dest", COLUMNS, |m| {
        anchored(m, (vec![], vec![]), None, &[(None, 0)])
    }),
    (
        "a borrowed result is not the anchored lone result of a specialized signature",
        COLUMNS,
        |m| {
            let pt = PtRef(m.pointees.len() as u32);
            m.pointees.push(Pointee::Place(PlaceTy::Value(U64)));
            anchored(m, (vec![], vec![Result_::Borrow(pt)]), None, &[]);
        },
    ),
    ("anchors are not ascending", COLUMNS, |m| {
        anchored(
            m,
            (vec![], vec![]),
            Some(TypeId(0)),
            &[(None, 1), (None, 0)],
        )
    }),
    ("anchor 0 is not an address parameter", COLUMNS, |m| {
        anchored(
            m,
            (vec![Param::Value(U64)], vec![]),
            Some(TypeId(0)),
            &[(None, 0)],
        )
    }),
    (
        "anchor 0 is kept by 1, not another mut address parameter",
        COLUMNS,
        |m| {
            let view = Param::Address {
                place: PlaceTy::Declared(TypeId(0)),
                loan: Loan::View,
            };
            anchored(m, (vec![view, view], vec![]), None, &[(Some(1), 0)]);
        },
    ),
    (
        "storage element range from v1 not proven within carrier length or capacity",
        STORAGE_COPY,
        |m| first!(m, b, Inst::Copy { len: CopyLen::Elements(n), .. } => *n = ValueId(5)),
    ),
    (
        "descriptor_code result must be ptr(fn g0)",
        DESCRIPTOR,
        |m| {
            let ty = ptr(m, Pointee::Function(SigId(1)));
            body(m).values[2] = ty;
        },
    ),
    (
        "pack_entry result must be ptr(pack_entry g0)",
        DESCRIPTOR,
        |m| {
            let ty = ptr(m, Pointee::PackEntry(SigId(1)));
            body(m).values[3] = ty;
        },
    ),
    ("a mut place overlaps closure callee a0", CALLBACK, |m| {
        let b = body(m);
        let args = b.calls[0].args;
        b.pools.args[args.start as usize] = Arg::Address(AddressId(0));
    }),
    ("carrier slice targets a dropping place", SLICE, |m| {
        let b = body(m);
        b.slots[1] = PlaceTy::Declared(TypeId(2));
        b.addresses[1].ty = PlaceTy::Declared(TypeId(2));
        let i = at(
            b,
            |x| matches!(x, Inst::StorageDead { slot } if slot.0 == 1),
        );
        let drop = Inst::Drop {
            address: AddressId(1),
            ty: TypeId(2),
            fail: None,
        };
        insert(b, i, i, drop);
    }),
    ("packet reads", PACKET, |m| {
        let b = body(m);
        let whole = walk(
            b,
            AddressBase::Slot(SlotId(0)),
            &[],
            PlaceTy::Declared(TypeId(0)),
        );
        let load = |x: &Inst| matches!(x, Inst::Simd { first, .. } if first.0 == 5);
        let i = at(b, load);
        insert(
            b,
            i,
            i,
            Inst::Address {
                address: whole,
                fail: None,
            },
        );
        let drop = Inst::Drop {
            address: whole,
            ty: TypeId(0),
            fail: None,
        };
        insert(b, i, i + 1, drop);
    }),
];
