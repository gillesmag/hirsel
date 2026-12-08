use super::*;
use hirsel_core_ir::{RtParam, RtTy};

impl Derive<'_> {
    pub(in crate::body) fn runtime(
        &mut self,
        c: &mut Code,
        op: RtOp,
        args: &[ValueId],
    ) -> Option<ValueId> {
        let wrapped: Vec<Arg> = args.iter().copied().map(Arg::Value).collect();
        self.runtime_args_with_failure(c, op, &wrapped, None)
    }

    pub(in crate::body) fn runtime_args(
        &mut self,
        c: &mut Code,
        op: RtOp,
        args: &[Arg],
    ) -> Option<ValueId> {
        self.runtime_args_with_failure(c, op, args, None)
    }

    pub(in crate::body) fn runtime_with_failure(
        &mut self,
        c: &mut Code,
        op: hirsel_core_ir::RtOp,
        args: &[ValueId],
        fail: Option<BlockId>,
    ) -> Option<ValueId> {
        let wrapped: Vec<Arg> = args.iter().copied().map(Arg::Value).collect();
        self.runtime_args_with_failure(c, op, &wrapped, fail)
    }

    pub(in crate::body) fn runtime_args_with_failure(
        &mut self,
        c: &mut Code,
        op: hirsel_core_ir::RtOp,
        args: &[Arg],
        fail: Option<BlockId>,
    ) -> Option<ValueId> {
        let rt_sig = op.descriptor();
        let params: Vec<Param> = rt_sig
            .params
            .iter()
            .zip(args.iter())
            .map(|(rp, arg)| match (rp, *arg) {
                (RtParam::Value(RtTy::Scalar(s)), _) => Param::Value(Ty::Scalar(*s)),
                (RtParam::Value(RtTy::Vector(v)), _) => Param::Value(Ty::Vector(*v)),
                (RtParam::Value(RtTy::Ptr(_)), Arg::Value(v)) => {
                    Param::Value(c.body.values[v.index()])
                }
                (RtParam::Address { loan, .. }, Arg::Address(a)) => Param::Address {
                    place: c.body.addresses[a.index()].ty,
                    loan: *loan,
                },
                (rp, arg) => panic!("glue runtime arg mismatch for {op:?}: {rp:?} vs {arg:?}"),
            })
            .collect();
        let results_tys: Vec<Ty> = rt_sig
            .results
            .iter()
            .map(|rt| match rt {
                RtTy::Scalar(s) => Ty::Scalar(*s),
                RtTy::Vector(v) => Ty::Vector(*v),
                RtTy::Ptr(rp) => match *rp {
                    hirsel_core_ir::RtPtr::Place(place) => {
                        ptr_ty(self.module, Pointee::Place(place))
                    }
                    hirsel_core_ir::RtPtr::SharedNode(item) => {
                        node_ptr(self.module, FieldTy::Shared(TypeRef(item.0)))
                    }
                    hirsel_core_ir::RtPtr::LatestArcNode(arc_row) => {
                        let inner = match &self.module.types[arc_row.index()].body {
                            ShapeBody::Record(fields) => match fields.as_slice() {
                                [f] => match f.ty {
                                    FieldTy::Arc(inner) => inner,
                                    _ => TypeRef(arc_row.0),
                                },
                                _ => TypeRef(arc_row.0),
                            },
                            _ => TypeRef(arc_row.0),
                        };
                        node_ptr(self.module, FieldTy::Arc(inner))
                    }
                    hirsel_core_ir::RtPtr::ResourceNode(item) => {
                        node_ptr(self.module, FieldTy::Inline(TypeRef(item.0)))
                    }
                    hirsel_core_ir::RtPtr::Token(kind) => ptr_ty(self.module, Pointee::Token(kind)),
                    hirsel_core_ir::RtPtr::ByteStorage => byte_storage_ptr(self.module),
                    other => panic!("glue runtime op {op:?} returned pointer {other:?}"),
                },
            })
            .collect();
        let sig = Signature::new(params, results_tys, None);
        let result = sig.results.first().map(|&ty| c.value(ty));
        let signature = signature_id(self.module, sig);
        let args = PoolRange::push(&mut c.body.pools.args, args.iter().copied());
        let results = PoolRange::push(&mut c.body.pools.values, result);
        let call = CallId(c.body.calls.len() as u32);
        c.body.calls.push(CallSite {
            callee: Callee::Runtime(op),
            signature,
            args,
            results,
            fail,
            cold: false,
        });
        c.inst(Inst::Call { call });
        result
    }
}
