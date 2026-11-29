use super::*;

impl Cx<'_, '_, '_> {
    pub(super) fn startup_handle(
        &mut self,
        binding: u16,
        result: TyId,
        n: NodeId,
    ) -> Option<Option<ValueId>> {
        let u = Ty::Scalar(Scalar::U64);
        let [handle, ..] = if binding == u16::MAX - 5 {
            self.runtime_row(RtOp::FrontSession, &[], n)?
        } else {
            let field = self.konst(u, u64::from(binding == u16::MAX - 4), n)?;
            self.runtime_row(RtOp::LaunchHandle, &[Arg::Value(field)], n)?
        };
        let has_handle = self.runtime_nonzero(u, handle, n)?;
        Some(self.runtime_result(
            result,
            has_handle,
            n,
            |cx, to, ty| {
                if let Some(at) =
                    cx.runtime_field(to, &[Step::CaseField { case: 1, field: 0 }], ty, n)
                {
                    cx.runtime_store(at, &[], u, handle, n);
                }
            },
            |_, _, _| {},
        ))
    }
}
