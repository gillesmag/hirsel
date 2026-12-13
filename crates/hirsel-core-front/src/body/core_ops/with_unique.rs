use super::*;

impl Cx<'_, '_, '_> {
    pub(super) fn runtime_with_unique(
        &mut self,
        kind: Counted,
        item: TyId,
        vals: &[Option<ValueId>],
        result: TyId,
        n: NodeId,
    ) -> Option<ValueId> {
        let id = self.runtime_type(item, n)?;
        let node = self.runtime_handle(vals[0]?, n);
        let callback = vals[1]?;
        let ok = self.value(Ty::Scalar(Scalar::Bool));
        self.inst(
            Inst::TryUnwrap {
                result: ok,
                node,
                kind,
            },
            n,
        );
        self.runtime_result(
            result,
            ok,
            n,
            |cx, to, ty| {
                if let Some(payload) = cx.owner_payload(node, id, true, n) {
                    let pointer = cx.pointer(payload, n);
                    let callable = cx.t.mk(TyKind::Fn(
                        vec![(Mode::Mut, item)],
                        ty,
                        Marks::NONE,
                        Callable::Scoped,
                    ));
                    let value = cx.call_lowered(callable, callback, &[Some(pointer)], n);
                    cx.runtime_case_payload(to, 1, ty, value, n);
                }
            },
            |_, _, _| {},
        )
    }
}
