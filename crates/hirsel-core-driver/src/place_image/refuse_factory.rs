use super::*;

/// A direct call or a call through the factory descriptor reaches this
/// implementation in the private projection. Keep the factory's exact ABI.
pub(super) fn refuse_factory(module: &mut Module, row: usize, helper: Helper) {
    use hirsel_core_ir::{
        AddressBase, AddressId, AddressInfo, Block, Body, PlaceTy, PoolRange, RaiseCause, Scalar,
        SeqWord, SlotId, Static, StaticId, Step, TypeId, ValueId,
    };
    use hirsel_core_layout::{Carried, Field, FieldTy, Repr, Shape};
    let text: &[u8] = match helper {
        Helper::Install => b"ClassInstallCallsServingFactory",
        Helper::Prepare => b"PrepareCallsServingFactory",
    };
    let data = StaticId(module.statics.len() as u32);
    module.statics.push(Static::Bytes {
        align: 1,
        bytes: text.to_vec(),
    });
    let string = TypeId(module.types.len() as u32);
    module.types.push(Arc::new(Shape {
        name: "$class_install_failure".into(),
        repr: Repr::Own,
        carried: Carried::Address,
        body: hirsel_core_layout::Body::Record(vec![Field {
            name: "text".into(),
            ty: FieldTy::Seq(Box::new(FieldTy::Scalar(Scalar::U8))),
        }]),
        presentation: Default::default(),
        finalizer: None,
        clone: None,
        codec: None,
        key_codec: None,
        held: None,
        send: true,
        grant: 0,
    }));
    let old = module.functions[row].body.take().unwrap();
    let mut body = Body::default();
    let params = old.blocks[0].params.get(&old.pools.values).unwrap();
    body.values
        .extend(params.iter().map(|p| old.values[p.index()]));
    let params = PoolRange::push(
        &mut body.pools.values,
        (0..params.len()).map(|i| ValueId(i as u32)),
    );
    let slot = SlotId(0);
    body.slots.push(PlaceTy::Declared(string));
    body.insts.push(Inst::StorageLive { slot });
    // A failure message may outlive the helper call. StaticString pins the
    // image's literals with the same ownership as an ordinary Hirsel fail.
    let mut value = |ty| {
        let v = ValueId(body.values.len() as u32);
        body.values.push(ty);
        v
    };
    let static_pt = module.intern_pointee(hirsel_core_ir::Pointee::Static(data));
    let storage_pt = module.intern_pointee(hirsel_core_ir::Pointee::Storage(FieldTy::Seq(
        Box::new(FieldTy::Scalar(Scalar::U8)),
    )));
    let literal = value(hirsel_core_ir::Ty::Ptr(static_pt));
    let len = value(SeqWord::Len.ty(storage_pt));
    let data_ptr = value(SeqWord::Data.ty(storage_pt));
    let cap = value(SeqWord::Cap.ty(storage_pt));
    body.insts.push(Inst::ReadStatic {
        result: literal,
        data,
    });
    body.insts.push(Inst::Const {
        result: len,
        bits: text.len() as u64,
    });
    let op = hirsel_core_ir::RtOp::StaticString;
    let signature = module.intern_signature(hirsel_core_ir::Signature {
        params: vec![
            hirsel_core_ir::Param::Value(hirsel_core_ir::Ty::Ptr(static_pt)),
            hirsel_core_ir::Param::Value(hirsel_core_ir::Ty::Scalar(Scalar::U64)),
        ],
        results: vec![
            hirsel_core_ir::Ty::Ptr(storage_pt),
            hirsel_core_ir::Ty::Scalar(Scalar::U64),
        ],
        dest: None,
        anchors: Vec::new(),
        never: false,
    });
    body.calls.push(hirsel_core_ir::CallSite {
        callee: Callee::Runtime(op),
        signature,
        args: PoolRange::push(
            &mut body.pools.args,
            [
                hirsel_core_ir::Arg::Value(literal),
                hirsel_core_ir::Arg::Value(len),
            ],
        ),
        results: PoolRange::push(&mut body.pools.values, [data_ptr, cap]),
        fail: None,
        cold: false,
    });
    body.insts.push(Inst::Call {
        call: hirsel_core_ir::CallId(0),
    });
    for (word, v) in [
        (SeqWord::Data, data_ptr),
        (SeqWord::Len, len),
        (SeqWord::Cap, cap),
    ] {
        let address = AddressId(body.addresses.len() as u32);
        body.addresses.push(AddressInfo {
            base: AddressBase::Slot(slot),
            steps: PoolRange::push(&mut body.pools.steps, [Step::Field(0), Step::Seq(word)]),
            ty: PlaceTy::Value(word.ty(storage_pt)),
        });
        body.insts.push(Inst::Address {
            address,
            fail: None,
        });
        body.insts.push(Inst::Store { address, value: v });
    }
    let whole = AddressId(body.addresses.len() as u32);
    body.addresses.push(AddressInfo {
        base: AddressBase::Slot(slot),
        steps: PoolRange::EMPTY,
        ty: PlaceTy::Declared(string),
    });
    body.insts.push(Inst::Address {
        address: whole,
        fail: None,
    });
    body.blocks.push(Block {
        params,
        insts: PoolRange::new(0, body.insts.len() as u32),
        anchor: None,
        decision: false,
    });
    body.inst_anchors.resize(body.insts.len(), None);
    body.terminators.push(Terminator::Raise {
        cause: RaiseCause::Fail(whole),
        cleanup: None,
    });
    module.functions[row].body = Some(body);
}
