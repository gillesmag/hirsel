//! Element places: the walk to a list element, and the pointer it starts from.
use super::*;

impl Cx<'_, '_, '_> {
    pub(in crate::body) fn list_element(
        &mut self,
        item: TyId,
        header: ValueId,
        index: ValueId,
        n: NodeId,
    ) -> Option<ValueId> {
        let carrier = self.list_carrier(item, n)?;
        let data = self.carrier_word(header, carrier, SeqWord::Data, n);
        let stride = self.layout_size(item, false, n)?;
        let (offset, _) = self.list_arith(ArithOp::Mul, ArithMode::Wrapping, index, stride, n);
        let place = match self.rep(item) {
            Ok(rep) => rep
                .stored()
                .unwrap_or(PlaceTy::Value(Ty::Scalar(Scalar::U8))),
            Err(what) => {
                self.gap(n, what);
                return None;
            }
        };
        let base = self.element_base(item, data, place, n)?;
        let at = self.address(AddressBase::Value(base), &[Step::Byte(offset)], place, n);
        let pointer = self.pointer(at, n);
        Some(pointer)
    }

    /// The pointer a typed walk to an element of `item` starts from: the carrier's
    /// `data`, or, for a zero-sized element, a frame slot of its row. A zero-sized
    /// element is never stored, so its carrier's `data` stays null, and a typed
    /// walk from null stops the run with `Null` (FAIL-15). A raw walk (`place` a
    /// value type) starts from `data` as it is.
    pub(in crate::body) fn element_base(
        &mut self,
        item: TyId,
        data: ValueId,
        place: PlaceTy,
        n: NodeId,
    ) -> Option<ValueId> {
        if !matches!(place, PlaceTy::Declared(_)) {
            return Some(data);
        }
        Some(match self.list_storage(item, n)? {
            ListStorage::Stored => data,
            ListStorage::Empty => {
                let slot = self.new_slot(place, n);
                self.pointer(slot, n)
            }
            ListStorage::Dynamic(on) => {
                let zero_sized = self.new_block(&[]);
                let stored = self.new_block(&[]);
                let done = self.new_block(&[Ty::Ptr]);
                self.list_branch(on, zero_sized, stored, n);
                self.start(zero_sized);
                let slot = self.new_slot(place, n);
                let pointer = self.pointer(slot, n);
                self.jump(done, &[pointer], n);
                self.start(stored);
                self.jump(done, &[data], n);
                self.start(done);
                self.block_params(done)[0]
            }
        })
    }
}
