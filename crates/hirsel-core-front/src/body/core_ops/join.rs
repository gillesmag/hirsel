//! `task.join` and `task.try_join`: one runtime row each, sharing the JoinError arm.
use super::*;

impl Cx<'_, '_, '_> {
    pub(super) fn runtime_join(
        &mut self,
        item: TyId,
        task: ValueId,
        result: TyId,
        n: NodeId,
    ) -> Option<ValueId> {
        let handle = self.runtime_handle(task, n);
        let id = self.runtime_type(item, n)?;
        let output = self.new_slot(PlaceTy::Declared(id), n);
        let [status, causes, ..] = self.runtime_row(
            RtOp::Join { r: id },
            &[Arg::Value(handle), Arg::Address(output)],
            n,
        )?;
        self.consume(Some(task), n);
        let ok = self.runtime_compare(Ty::Scalar(Scalar::U8), status, 0, n)?;
        self.runtime_result(
            result,
            ok,
            n,
            |cx, to, ty| {
                let value = cx.runtime_read(output, ty, n);
                cx.runtime_case_payload(to, 0, ty, value, n);
            },
            |cx, to, error| {
                if let Some(to) =
                    cx.runtime_field(to, &[Step::CaseField { case: 1, field: 0 }], error, n)
                {
                    cx.join_error(to, error, status, causes, n);
                }
            },
        )
    }

    /// `task.try_join`: `Ok` holds the `Result[R, JoinError]` that `join` gives
    /// once the child has ended; a running child gives `Error` with the handle,
    /// which the caller owns again. The row never waits and never fails.
    pub(super) fn runtime_try_join(
        &mut self,
        item: TyId,
        task: ValueId,
        result: TyId,
        n: NodeId,
    ) -> Option<ValueId> {
        let handle = self.runtime_handle(task, n);
        let id = self.runtime_type(item, n)?;
        let output = self.new_slot(PlaceTy::Declared(id), n);
        let [kind, causes, ..] = self.runtime_row(
            RtOp::TryJoin { r: id },
            &[Arg::Value(handle), Arg::Address(output)],
            n,
        )?;
        // Both a joined child and a returned handle now own the taken value.
        self.consume(Some(task), n);
        let running = self.konst(
            Ty::Scalar(Scalar::U8),
            hirsel_core_layout::event::JOIN_RUNNING,
            n,
        )?;
        let ended = self.value(Ty::Scalar(Scalar::Bool));
        self.inst(
            Inst::Compare {
                result: ended,
                op: CompareOp::Ne,
                left: kind,
                right: running,
            },
            n,
        );
        self.runtime_result(
            result,
            ended,
            n,
            |cx, to, outcome| {
                let TyKind::Adt(_, arguments) = cx.t.kind(outcome).clone() else {
                    return;
                };
                let Some(at) =
                    cx.runtime_field(to, &[Step::CaseField { case: 0, field: 0 }], outcome, n)
                else {
                    return;
                };
                let Some(ok) = cx.runtime_compare(Ty::Scalar(Scalar::U8), kind, 0, n) else {
                    return;
                };
                let yes = cx.new_block(&[]);
                let no = cx.new_block(&[]);
                let join = cx.new_block(&[]);
                cx.runtime_branch(ok, yes, no, n);
                cx.start(yes);
                let value = cx.runtime_read(output, arguments[0], n);
                cx.runtime_case_payload(at, 0, arguments[0], value, n);
                cx.jump(join, &[], n);
                cx.start(no);
                cx.inst(
                    Inst::SetCase {
                        address: at,
                        case: 1,
                    },
                    n,
                );
                if let Some(error) = cx.runtime_field(
                    at,
                    &[Step::CaseField { case: 1, field: 0 }],
                    arguments[1],
                    n,
                ) {
                    cx.join_error(error, arguments[1], kind, causes, n);
                }
                cx.jump(join, &[], n);
                cx.start(join);
            },
            |cx, to, handle| cx.runtime_case_payload(to, 1, handle, Some(task), n),
        )
    }

    /// A `JoinError` at `to`: `Failed` for `kind` 1, else `Cancelled`, each
    /// holding the child's chain `causes`.
    fn join_error(
        &mut self,
        to: AddressId,
        error: TyId,
        kind: ValueId,
        causes: ValueId,
        n: NodeId,
    ) {
        let TyKind::Adt(decl, _) = self.t.kind(error).clone() else {
            return;
        };
        let DeclBody::Variant(cases) = &self.p.decls[decl.index()].body else {
            return;
        };
        let cause_ty = cases[0].fields[0].ty;
        let Some(failed) = self.runtime_compare(Ty::Scalar(Scalar::U8), kind, 1, n) else {
            return;
        };
        let yes = self.new_block(&[]);
        let no = self.new_block(&[]);
        let join = self.new_block(&[]);
        self.runtime_branch(failed, yes, no, n);
        for (block, case) in [(yes, 0), (no, 1)] {
            self.start(block);
            self.inst(Inst::SetCase { address: to, case }, n);
            if let Some(field) =
                self.runtime_field(to, &[Step::CaseField { case, field: 0 }], cause_ty, n)
            {
                let causes_ty = self.b.values[causes.index()];
                self.runtime_store(field, &[Step::Field(0)], causes_ty, causes, n);
            }
            self.jump(join, &[], n);
        }
        self.start(join);
    }
}
