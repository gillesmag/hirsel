use super::*;

impl<'c, 'a> Cx<'c, 'a, '_> {
    /// SEM-1 `int.ilog2(x)` on an unsigned `x` of `width` bits is
    /// `Some(width - 1 - leading_zeros(x))`, and `None` for 0.
    pub(super) fn ilog2(
        &mut self,
        input: TyId,
        (signed, width, ty): (bool, u32, Ty),
        result_ty: TyId,
        operand: Option<ValueId>,
        n: NodeId,
    ) -> Option<ValueId> {
        if signed {
            let x = self.shown(input);
            self.refuse(
                "SEM-1",
                n,
                format!("`int.ilog2` takes an unsigned integer, not `{x}`"),
            );
            return None;
        }
        let operand = operand?;
        if !self.live() {
            return None;
        }
        let leading = self.value(ty);
        self.inst(
            Inst::ScalarUnary {
                result: leading,
                op: hirsel_core_ir::ScalarUnaryOp::LeadingZeros,
                operand,
            },
            n,
        );
        let u32_ = Ty::Scalar(Scalar::U32);
        let mode = if width > 32 {
            ConvertMode::Truncate
        } else {
            ConvertMode::Widen
        };
        let leading = self.numeric_convert(u32_, mode, leading, n)?;
        let top = self.konst(u32_, u64::from(width - 1), n)?;
        // At 0 the count is the width and this wraps; the Option discards it.
        let log = self.numeric_arith(u32_, ArithOp::Sub, top, leading, n)?;
        let zero = self.konst(ty, 0, n)?;
        let nonzero = self.numeric_compare(CompareOp::Ne, operand, zero, n);
        self.numeric_option(result_ty, scalar(Scalar::U32), log, nonzero, n)
    }
}

impl Cx<'_, '_, '_> {
    pub(in crate::body) fn numeric_branch(
        &mut self,
        condition: ValueId,
        yes: BlockId,
        no: BlockId,
        n: NodeId,
    ) {
        let (yes, no) = (self.edge(yes, &[]), self.edge(no, &[]));
        self.end(Terminator::Branch { condition, yes, no }, Some(n));
    }

    pub(in crate::body) fn float_conversion_error(
        &mut self,
        to: AddressId,
        flag: ValueId,
        join: BlockId,
        n: NodeId,
    ) -> Option<()> {
        self.inst(
            Inst::SetCase {
                address: to,
                case: 1,
            },
            n,
        );
        let error = self.prelude("FloatError", n)?;
        let error = self.t.mk(TyKind::Adt(error, vec![]));
        let place = self.place_ty(error, n)?;
        let at = self.address(
            AddressBase::Address(to),
            &[Step::CaseField { case: 1, field: 0 }],
            place,
            n,
        );
        let one = self.konst(Ty::Scalar(Scalar::U8), 1, n)?;
        let nan = self.numeric_compare(CompareOp::Eq, flag, one, n);
        let nan_block = self.new_block(&[]);
        let range_block = self.new_block(&[]);
        self.numeric_branch(nan, nan_block, range_block, n);
        self.start(nan_block);
        self.inst(
            Inst::SetCase {
                address: at,
                case: 0,
            },
            n,
        );
        self.jump(join, &[], n);
        self.start(range_block);
        self.inst(
            Inst::SetCase {
                address: at,
                case: 1,
            },
            n,
        );
        self.jump(join, &[], n);
        Some(())
    }
}
