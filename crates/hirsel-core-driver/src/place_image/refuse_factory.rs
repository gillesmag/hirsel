use super::*;

/// A direct call or a call through the factory descriptor reaches this
/// implementation in the private projection. Keep the factory's exact ABI.
pub(super) fn refuse_factory(module: &mut Module, row: usize, helper: Helper) {
    use hirsel_core_ir::{
        AddressBase, AddressId, AddressInfo, Block, Body, PlaceTy, PoolRange, RaiseCause, Scalar,
        SeqWord, SlotId, Static, StaticId, TypeId, ValueId,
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
            hirsel_core_ir::Param::Borrow {
                pt: static_pt,
                loan: hirsel_core_ir::Loan::View,
            },
            hirsel_core_ir::Param::Value(hirsel_core_ir::Ty::Scalar(Scalar::U64)),
        ],
        results: vec![
            hirsel_core_ir::Result_::Own(storage_pt),
            hirsel_core_ir::Result_::Value(hirsel_core_ir::Ty::Scalar(Scalar::U64)),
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
    // The pinned block becomes the String's carrier as an ordinary Hirsel
    // literal does: data and cap words are written only by a carrier or grow.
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
    body.insts.push(Inst::Carrier {
        to: whole,
        kind: hirsel_core_ir::CarrierKind::Block {
            block: data_ptr,
            len,
            capacity: cap,
        },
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

#[cfg(test)]
mod tests {
    use super::super::Helper;

    #[test]
    fn refused_factory_body_is_well_formed() {
        let source = "core v1
type t0 = own \"Result\" send | Ok { 0: t1 } | Error { 0: t2 }
type t1 = own \"()\" nothing send { }
type t2 = own \"Exit\" send { status: u8 }
sig g0 = (u64, u64) -> () dest t0
pointee p0 = place t0
inst n0 = local/app@1/main/$prepare$serve [] []
fn f0 = n0 g0 {
b0(v0: ptr p0, v1: u64, v2: u64):
  return
}
";
        for helper in [Helper::Install, Helper::Prepare] {
            let mut module = hirsel_core_ir::text::parse(source).unwrap();
            super::refuse_factory(&mut module, 0, helper);
            hirsel_core_ir::wf::module(&module)
                .unwrap_or_else(|e| panic!("{e}\n{}", hirsel_core_ir::text::print(&module)));
        }
    }
}
