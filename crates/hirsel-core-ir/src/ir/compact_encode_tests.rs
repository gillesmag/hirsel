use super::*;
use crate::debug_bundle::{DebugBinding, DebugLocation, DebugRows};
use hirsel_core_layout::Handle;

#[test]
fn direct_compact_encoding_matches_serde_byte_for_byte() {
    let mut module = Module::default();
    module.items.push(DefPath::core("list.push"));
    module.types.push(std::sync::Arc::new(Shape {
        name: "core@1/core/List[u64]".into(),
        presentation: Presentation {
            value: Hint::Element(Box::new(Hint::String)),
            fields: vec![Hint::Layout, Hint::Fixed("secret".into())],
        },
        repr: Repr::Compact(Width::U32),
        carried: Carried::Value(Ty::Scalar(Scalar::U64)),
        body: ShapeBody::Record(vec![Field {
            name: "items".into(),
            ty: FieldTy::Seq(Box::new(FieldTy::Array(
                Box::new(FieldTy::Inline(TypeRef(0))),
                300,
            ))),
        }]),
        finalizer: Some(FuncRef(1)),
        clone: None,
        codec: Some(FuncRef(2)),
        key_codec: Some(FuncRef(300)),
        grant: 1024,
        send: true,
        held: Some(FieldTy::Map(
            Box::new(FieldTy::Scalar(Scalar::U8)),
            Box::new(FieldTy::Shared(TypeRef(0))),
        )),
    }));
    module.types.push(std::sync::Arc::new(Shape {
        name: "app@1/m/Callables".into(),
        presentation: Presentation::default(),
        repr: Repr::Scoped,
        carried: Carried::Address,
        body: ShapeBody::Record(vec![
            Field {
                name: "borrowed".into(),
                ty: FieldTy::BorrowMut(PtRef(0)),
            },
            Field {
                name: "buffer".into(),
                ty: FieldTy::Mut(Box::new(FieldTy::Seq(Box::new(FieldTy::Scalar(
                    Scalar::U8,
                ))))),
            },
            Field {
                name: "plain".into(),
                ty: FieldTy::Fn(hirsel_core_layout::SigRef(0)),
            },
            Field {
                name: "owned".into(),
                ty: FieldTy::OwnFn(hirsel_core_layout::SigRef(0)),
            },
            Field {
                name: "scoped".into(),
                ty: FieldTy::ScopedFn(hirsel_core_layout::SigRef(0)),
            },
            Field {
                name: "dest".into(),
                ty: FieldTy::Dest,
            },
            Field {
                name: "writer".into(),
                ty: FieldTy::Writer,
            },
            Field {
                name: "code".into(),
                ty: FieldTy::Code(hirsel_core_layout::SigRef(0)),
            },
            Field {
                name: "slot".into(),
                ty: FieldTy::CodeSlot(hirsel_core_layout::SigRef(0)),
            },
            Field {
                name: "desc".into(),
                ty: FieldTy::Descriptor(hirsel_core_layout::SigRef(0)),
            },
            Field {
                name: "ptr".into(),
                ty: FieldTy::Ptr(PtRef(0)),
            },
            Field {
                name: "held".into(),
                ty: FieldTy::Handle(Handle::Held),
            },
        ]),
        finalizer: None,
        clone: None,
        codec: None,
        key_codec: None,
        grant: 0,
        send: false,
        held: None,
    }));
    module.statics.push(Static::Bytes {
        align: 8,
        bytes: b"hello world".to_vec(),
    });
    module.statics.push(Static::Computed {
        ty: FieldTy::Scalar(Scalar::U64),
        constant: DefPath::core("consts.x"),
    });
    module.pointees.push(Pointee::Token(TokenKind::Env));
    module
        .pointees
        .push(Pointee::Place(PlaceTy::Declared(TypeId(0))));
    module.pointees.push(Pointee::Descriptor(SigId(0)));
    module.pointees.push(Pointee::PackSlot(SigId(0)));
    module.pointees.push(Pointee::PackEntry(SigId(0)));
    module.signatures.push(Signature {
        params: vec![
            Param::Value(Ty::Scalar(Scalar::U64)),
            Param::Address {
                place: PlaceTy::Declared(TypeId(0)),
                loan: Loan::Mut,
            },
            Param::Own(PtRef(1)),
            Param::Borrow {
                pt: PtRef(1),
                loan: Loan::View,
            },
        ],
        results: vec![
            Result_::Own(PtRef(0)),
            Result_::Borrow(PtRef(1)),
            Result_::Value(Ty::Vector(Vector::U8x16)),
        ],
        dest: Some(TypeId(0)),
        anchors: vec![
            Kept {
                fields: vec![],
                into: Held::Result,
                from: crate::KeptFrom::Place(0),
            },
            Kept {
                fields: vec![],
                into: Held::Result,
                from: crate::KeptFrom::Region(300),
            },
            Kept {
                fields: vec![],
                into: Held::Param(1),
                from: crate::KeptFrom::Place(300),
            },
        ],
        never: false,
    });
    module.instances.push(InstanceKey {
        definition: DefPath::core("main.f"),
        arguments: vec![TypeId(0)],
        dictionaries: vec!["dict".into()],
    });
    let body = Body {
        callable_parameters: vec![ValueId(0)],
        values: vec![
            Ty::Scalar(Scalar::U64),
            Ty::Ptr(PtRef(0)),
            Ty::Vector(Vector::I32x4),
        ],
        slots: vec![
            PlaceTy::Value(Ty::Ptr(PtRef(0))),
            PlaceTy::Declared(TypeId(0)),
        ],
        addresses: vec![AddressInfo {
            base: AddressBase::Slot(SlotId(0)),
            steps: PoolRange::new(0, 2),
            ty: PlaceTy::Declared(TypeId(0)),
        }],
        blocks: vec![Block {
            params: PoolRange::new(0, 1),
            insts: PoolRange::new(0, 6),
            anchor: Some(Anchor {
                item: ItemId(0),
                start: 10,
                end: 400,
            }),
            decision: true,
        }],
        terminators: vec![
            Terminator::Jump(EdgeId(0)),
            Terminator::Branch {
                condition: ValueId(0),
                yes: EdgeId(0),
                no: EdgeId(1),
            },
            Terminator::Switch {
                value: ValueId(0),
                arms: PoolRange::new(0, 1),
                otherwise: EdgeId(0),
            },
            Terminator::Return(PoolRange::new(0, 1)),
            Terminator::Unreachable,
            Terminator::Raise {
                cause: RaiseCause::Assert {
                    text: AddressId(0),
                    left: AddressId(0),
                    right: AddressId(0),
                    op: CompareOp::Ne,
                },
                cleanup: Some(BlockId(0)),
            },
            Terminator::Propagate,
        ],
        parked_returns: Default::default(),
        insts: vec![
            Inst::Const {
                result: ValueId(0),
                bits: 70_000,
            },
            Inst::Binary {
                result: ValueId(1),
                op: BinaryOp::Add,
                left: ValueId(0),
                right: ValueId(0),
                fail: Some(BlockId(0)),
            },
            Inst::Alloc {
                result: ValueId(1),
                available: ValueId(2),
                region_entry: Some(ValueId(0)),
                kind: AllocKind::own(FieldTy::Seq(Box::new(FieldTy::Scalar(Scalar::U8)))),
                place: AllocPlace::ByteTail(ValueId(0)),
                charge: ValueId(0),
                overflow: None,
                size: AllocSize::Capacity(ValueId(0)),
                align: 16,
            },
            Inst::LayoutConst {
                result: ValueId(1),
                query: LayoutQuery::BlockSize {
                    ty: TypeId(0),
                    prefix: 24,
                },
            },
            Inst::BuiltinUse {
                definition: DefPath::core("int.add"),
            },
            Inst::StackCheck {
                fail: Some(BlockId(0)),
            },
            Inst::Closure {
                to: AddressId(0),
                code: ValueId(1),
                env: ValueId(1),
            },
            Inst::Carrier {
                to: AddressId(0),
                kind: CarrierKind::Block {
                    block: ValueId(1),
                    len: ValueId(0),
                    capacity: ValueId(0),
                },
            },
            Inst::Carrier {
                to: AddressId(0),
                kind: CarrierKind::Empty,
            },
            Inst::Carrier {
                to: AddressId(0),
                kind: CarrierKind::MapStrongEmpty,
            },
            Inst::Copy {
                to: AddressId(0),
                from: AddressId(0),
                len: CopyLen::Whole,
                transfer: Transfer::Plain,
            },
            Inst::Copy {
                to: AddressId(0),
                from: AddressId(0),
                len: CopyLen::Elements(ValueId(0)),
                transfer: Transfer::Plain,
            },
            Inst::Move {
                to: AddressId(0),
                from: AddressId(0),
                len: CopyLen::Bytes(ValueId(0)),
            },
        ],
        inst_anchors: vec![
            None,
            Some(Anchor {
                item: ItemId(0),
                start: 1,
                end: 300,
            }),
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            None,
        ],
        calls: vec![
            CallSite {
                callee: Callee::Direct(FuncId(0)),
                signature: SigId(0),
                args: PoolRange::new(0, 2),
                results: PoolRange::new(0, 1),
                fail: None,
                cold: true,
            },
            CallSite {
                callee: Callee::Closure(AddressId(0)),
                signature: SigId(0),
                args: PoolRange::EMPTY,
                results: PoolRange::EMPTY,
                fail: None,
                cold: false,
            },
            CallSite {
                callee: Callee::Runtime(RtOp::Cancel),
                signature: SigId(0),
                args: PoolRange::EMPTY,
                results: PoolRange::EMPTY,
                fail: Some(BlockId(0)),
                cold: false,
            },
        ],
        edges: vec![Edge {
            target: BlockId(0),
            args: PoolRange::new(0, 1),
            cold: false,
        }],
        pools: Pools {
            values: vec![ValueId(0), ValueId(300)],
            steps: vec![
                Step::Deref,
                Step::CaseField { case: 1, field: 2 },
                Step::Seq(SeqWord::Len),
            ],
            args: vec![Arg::Value(ValueId(0)), Arg::Address(AddressId(0))],
            arms: vec![SwitchArm {
                value: 999,
                edge: EdgeId(0),
            }],
        },
        compact_roots: vec![CompactRoot {
            ty: TypeId(0),
            width: 4,
        }],
        debug: DebugRows {
            statements: vec![Anchor {
                item: ItemId(0),
                start: 5,
                end: 300,
            }],
            bindings: vec![DebugBinding {
                name: "x".into(),
                ty: "u64".into(),
                location: Some(DebugLocation::Value(ValueId(0))),
                declared: Anchor {
                    item: ItemId(0),
                    start: 5,
                    end: 6,
                },
                scope: Anchor {
                    item: ItemId(0),
                    start: 5,
                    end: 300,
                },
            }],
        },
    };
    module.functions.push(Function {
        instance: InstanceId(0),
        signature: SigId(0),
        body: Some(body),
        versioned: true,
        cold: false,
        pack_export: true,
    });
    module.placement_targets.insert(FuncId(0), vec![FuncId(0)]);
    module
        .code_variants
        .insert(FuncId(0), ContentHash([0xAB; 32]));

    let mut expected = Vec::new();
    encoding::write_compact_vec(&mut expected, &module).unwrap();
    let mut actual = Vec::new();
    write_compact_module(&mut actual, &module).unwrap();
    assert_eq!(actual, expected);

    let rows = DebugRows::of(&module);
    let mut expected_rows = Vec::new();
    encoding::write_compact_vec(&mut expected_rows, &rows).unwrap();
    let mut actual_rows = Vec::new();
    write_compact_debug_rows(&mut actual_rows, &rows).unwrap();
    assert_eq!(actual_rows, expected_rows);

    #[cfg(unix)]
    {
        let mut body = module.functions[0].body.take().unwrap();
        body.parked_returns.extend([BlockId(0), BlockId(65536)]);
        for id in [0, 250, 251, 65535, 65536, u32::MAX] {
            let unit = id as usize;
            let function = FuncId(id);
            expected.clear();
            actual.clear();
            encoding::write_compact_vec(
                &mut expected,
                &(unit, function, &body, &body.parked_returns, &body.debug),
            )
            .unwrap();
            write_body_frame(&mut actual, unit, function, &body).unwrap();
            assert_eq!(actual, expected);
        }
    }
}

#[test]
fn compact_reader_rejects_unversioned_and_incompatible_modules() {
    let mut bytes = Vec::new();
    write_compact_module(&mut bytes, &Module::default()).unwrap();
    let prefix = ModuleFormat::PREFIX;
    assert_eq!(&bytes[..prefix.len()], &prefix);
    assert!(encoding::read_compact::<Module>(&bytes).is_ok());
    // An empty unversioned module is the same ten empty row vectors.
    assert!(encoding::read_compact::<Module>(&bytes[prefix.len()..]).is_err());
    bytes[3] -= 1;
    assert!(encoding::read_compact::<Module>(&bytes).is_err());
}
