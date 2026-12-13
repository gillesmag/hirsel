use super::*;

impl Cx<'_, '_, '_> {
    pub(in crate::body) fn list_append(
        &mut self,
        item: TyId,
        header: ValueId,
        source: ValueId,
        grow: bool,
        n: NodeId,
    ) -> Option<()> {
        let carrier = self.list_carrier(item, n)?;
        let remaining = if grow && item == scalar(Scalar::U8) {
            self.reserved_append(header, source)
        } else {
            None
        };
        let count = self.carrier_word(source, carrier, SeqWord::Len, n);
        if grow && remaining.is_none() {
            self.list_reserve_shared(item, header, count, Ask::Bounded, n)?;
        }
        let old_len = self.carrier_word(header, carrier, SeqWord::Len, n);
        let cap = self.carrier_word(header, carrier, SeqWord::Cap, n);
        let src_len = self.carrier_word(source, carrier, SeqWord::Len, n);
        self.charge_elements(table::COPY, item, count, n)?;
        let zero = self.konst(Ty::Scalar(Scalar::U64), 0, n)?;
        let copying = self.list_compare(CompareOp::Ne, count, zero, n);
        let copy = self.new_block(&[]);
        let done = self.new_block(&[]);
        self.list_branch(copying, copy, done, n);
        self.start(copy);
        let (len, over) = self.list_arith(ArithOp::Add, ArithMode::Checked, old_len, count, n);
        let no_over = self.emit_unary(UnaryOp::Not, BOOL, over, n)?;
        let within = self.list_compare(CompareOp::Le, len, cap, n);
        let in_src = self.list_compare(CompareOp::Le, count, src_len, n);
        let ok = self.list_bool(BinaryOp::BitAnd, no_over, within, n);
        let ok = self.list_bool(BinaryOp::BitAnd, ok, in_src, n);
        self.require_invariant(ok, n);
        if let Some(elem_place) = self.rep_at(item, n)?.stored() {
            let from = self.carrier_deref_index(source, carrier, zero, elem_place, n);
            let to = self.carrier_deref_index(header, carrier, old_len, elem_place, n);
            self.inst(
                Inst::Copy {
                    to,
                    from,
                    len: hirsel_core_ir::CopyLen::Elements(count),
                    transfer: Transfer::Move,
                },
                n,
            );
        }
        self.set_carrier_word(header, carrier, SeqWord::Len, len, n);
        self.jump(done, &[], n);
        self.start(done);
        if let Some(remaining) = remaining {
            self.remember_room(header, remaining);
        }
        Some(())
    }
}
