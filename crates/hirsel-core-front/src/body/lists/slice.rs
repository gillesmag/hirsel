use super::*;

impl Cx<'_, '_, '_> {
    /// FORM #61: a range is a new non-owning carrier, copied through the result dest.
    pub(in crate::body) fn list_slice(
        &mut self,
        item: TyId,
        header: ValueId,
        lo: ValueId,
        hi: ValueId,
        result: TyId,
        n: NodeId,
    ) -> Option<ValueId> {
        let carrier = self.list_carrier(item, n)?;
        let len = self.carrier_word(header, carrier, SeqWord::Len, n);
        let data = self.carrier_word(header, carrier, SeqWord::Data, n);
        self.sequence_slice(item, data, len, lo, hi, result, n)
    }

    #[allow(clippy::too_many_arguments)]
    pub(in crate::body) fn sequence_slice(
        &mut self,
        item: TyId,
        data: ValueId,
        len: ValueId,
        lo: ValueId,
        hi: ValueId,
        result: TyId,
        n: NodeId,
    ) -> Option<ValueId> {
        let carrier = self.list_carrier(item, n)?;
        let id = match self.rep(result) {
            Ok(Rep::Place(id)) => id,
            Err(what) => {
                self.gap(n, what);
                return None;
            }
            _ => unreachable!("a List slice result has its list carrier"),
        };
        let ordered = self.list_compare(CompareOp::Le, lo, hi, n);
        let contained = self.list_compare(CompareOp::Le, hi, len, n);
        let valid = self.list_bool(BinaryOp::BitAnd, ordered, contained, n);
        let yes = self.new_block(&[]);
        let no = self.new_block(&[]);
        self.list_branch(valid, yes, no, n);
        self.start(no);
        let cleanup = self.fail_to(n);
        self.end(
            Terminator::Raise {
                cause: hirsel_core_ir::RaiseCause::Bounds,
                cleanup,
            },
            Some(n),
        );
        self.start(yes);
        let stride = self.layout_size(item, false, n)?;
        let (offset, _) = self.list_arith(ArithOp::Mul, ArithMode::Wrapping, lo, stride, n);
        let at = self.address(
            AddressBase::Value(data),
            &[Step::Byte(offset)],
            PlaceTy::Value(Ty::Scalar(Scalar::U8)),
            n,
        );
        let data = self.pointer(at, n);
        let (count, _) = self.list_arith(ArithOp::Sub, ArithMode::Wrapping, hi, lo, n);
        let to = self.new_slot(PlaceTy::Declared(id), n);
        let value = self.pointer(to, n);
        self.set_carrier_word(value, carrier, SeqWord::Data, data, n);
        // Capacity first: a typed len store is checked against it (FORM #113).
        self.set_carrier_word(value, carrier, SeqWord::Cap, count, n);
        self.set_carrier_word(value, carrier, SeqWord::Len, count, n);
        // The view has no owner and never drops the source elements or storage.
        Some(value)
    }
}
