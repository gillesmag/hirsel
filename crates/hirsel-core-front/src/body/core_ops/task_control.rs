//! `task.check_cancel`, `task.cancel`, and MEM-19's `task.widen` and
//! `task.give_back`: one runtime row each; the last two return a Capacity.
use super::*;

impl Cx<'_, '_, '_> {
    pub(super) fn runtime_task_control(
        &mut self,
        kernel: Kernel,
        vals: &[Option<ValueId>],
        result: TyId,
        n: NodeId,
    ) -> Option<ValueId> {
        let [admitted, available, ..] = match kernel {
            Kernel::CheckCancel => {
                self.runtime_row(RtOp::CheckCancel, &[], n)?;
                return None;
            }
            Kernel::Cancel => {
                let handle = self.runtime_handle(vals[0]?, n);
                self.runtime_row(RtOp::Cancel, &[Arg::Value(handle)], n)?;
                return None;
            }
            Kernel::Widen => {
                let handle = self.runtime_handle(vals[0]?, n);
                let args = [Arg::Value(handle), Arg::Value(vals[1]?)];
                self.runtime_row(RtOp::Widen, &args, n)?
            }
            Kernel::GiveBack => self.runtime_row(RtOp::GiveBack, &[Arg::Value(vals[0]?)], n)?,
            _ => unreachable!("the Kernel arm admits CheckCancel, Cancel, Widen or GiveBack"),
        };
        let requested = vals[usize::from(kernel == Kernel::Widen)]?;
        let ok = self.runtime_nonzero(Ty::Scalar(Scalar::U64), admitted, n)?;
        self.runtime_result(
            result,
            ok,
            n,
            |_, _, _| {},
            |cx, to, capacity| {
                let field = [Step::CaseField { case: 1, field: 0 }];
                if let Some(at) = cx.runtime_field(to, &field, capacity, n) {
                    cx.runtime_capacity(at, requested, available, n);
                }
            },
        )
    }
}
