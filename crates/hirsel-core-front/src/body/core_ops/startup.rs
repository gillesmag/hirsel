use super::*;

impl Cx<'_, '_, '_> {
    pub(super) fn runner_operation(
        &mut self,
        binding: u16,
        vals: &[Option<ValueId>],
        result: TyId,
        n: NodeId,
    ) -> Option<Option<ValueId>> {
        if binding == u16::MAX - 6 {
            let [kind, limit, ..] = self.runtime_row(RtOp::ByteGrant { current: true }, &[], n)?;
            let ty = self.runtime_type(result, n)?;
            let out = self.new_slot(PlaceTy::Declared(ty), n);
            let word = Ty::Scalar(Scalar::U64);
            self.runtime_store(out, &[Step::Field(0)], word, kind, n);
            self.runtime_store(out, &[Step::Field(1)], word, limit, n);
            return Some(Some(self.pointer(out, n)));
        }
        if (u16::MAX - 5..=u16::MAX - 3).contains(&binding) {
            return self.startup_handle(binding, result, n);
        }
        if binding == u16::MAX - 2 {
            return Some(
                self.runtime_row(RtOp::DescribeEmit, &[Arg::Value(vals[0]?)], n)
                    .map(|v| v[0]),
            );
        }
        if binding == u16::MAX - 1 {
            let view = self.runtime_type(result, n)?;
            let output = self.new_slot(PlaceTy::Declared(view), n);
            self.runtime_row(RtOp::LaunchTarget { view }, &[Arg::Address(output)], n)?;
            return Some(Some(self.pointer(output, n)));
        }
        if binding == u16::MAX {
            return Some(
                self.runtime_row(
                    RtOp::LaunchWord,
                    &[Arg::Value(vals[0]?), Arg::Value(vals[1]?)],
                    n,
                )
                .map(|v| v[0]),
            );
        }
        None
    }

    fn startup_handle(&mut self, binding: u16, result: TyId, n: NodeId) -> Option<Option<ValueId>> {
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
