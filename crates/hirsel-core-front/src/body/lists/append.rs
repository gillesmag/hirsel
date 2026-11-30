//! Append a slice, charging its bytes before copying and publishing its length. Without
//! `grow` the caller has proved the spare capacity holds it (`within.rs`).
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
        let old_len = self.carrier_word(header, carrier, SeqWord::Len, n);
        let count = self.carrier_word(source, carrier, SeqWord::Len, n);
        if grow && remaining.is_none() {
            self.list_reserve_shared(item, header, count, Ask::Bounded, n)?;
        }
        self.charge_elements(table::COPY, item, count, n)?;
        let zero = self.konst(Ty::Scalar(Scalar::U64), 0, n)?;
        let copying = self.list_compare(CompareOp::Ne, count, zero, n);
        let copy = self.new_block(&[]);
        let done = self.new_block(&[]);
        self.list_branch(copying, copy, done, n);
        self.start(copy);
        let target = self.list_element(item, header, old_len, n)?;
        let data = self.carrier_word(source, carrier, SeqWord::Data, n);
        let stride = self.layout_size(item, false, n)?;
        let (bytes, _) = self.list_arith(ArithOp::Mul, ArithMode::Wrapping, count, stride, n);
        let from = self.address(
            AddressBase::Value(data),
            &[],
            PlaceTy::Value(Ty::Scalar(Scalar::U8)),
            n,
        );
        let to = self.address(
            AddressBase::Value(target),
            &[],
            PlaceTy::Value(Ty::Scalar(Scalar::U8)),
            n,
        );
        self.inst(Inst::Copy { to, from, bytes }, n);
        let (len, _) = self.list_arith(ArithOp::Add, ArithMode::Wrapping, old_len, count, n);
        self.set_carrier_word(header, carrier, SeqWord::Len, len, n);
        self.jump(done, &[], n);
        self.start(done);
        if let Some(remaining) = remaining {
            self.remember_room(header, remaining);
        }
        Some(())
    }
}
