//! `arc.with_unique` and `rc.with_unique`: run the callback on the payload of a
//! handle that no one else holds.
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
        // A mut holder argument points at its carrier, whose first word is the node.
        let node = self.runtime_handle(vals[0]?, n);
        let callback = vals[1]?;
        // MEM-30: a closure a core body writes as the callback is core code, as
        // `cell.with`'s core function is, and takes no step on entry. A callable
        // the body was handed may be user code and steps.
        let written_here = self
            .kids(n)
            .get(2)
            .is_some_and(|&f| matches!(self.kind(f), NodeKind::Closure | NodeKind::ScopedClosure));
        let entry = if !self.steps_in_source && written_here {
            crate::body::closures::Entry::Core
        } else {
            crate::body::closures::Entry::Step
        };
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
                    let value =
                        cx.call_lowered_entry(callable, callback, &[Some(pointer)], n, entry);
                    cx.runtime_case_payload(to, 1, ty, value, n);
                }
            },
            |_, _, _| {},
        )
    }
}
