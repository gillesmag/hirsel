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
        let at = self.element_address(item, data, offset, place, n)?;
        Some(self.pointer(at, n))
    }

    /// The address of an element of `item` at byte `offset` from `data`, or a
    /// frame slot of `place` when `item` is zero-sized (since a zero-sized
    /// carrier's `data` stays null and a typed walk from null stops with `Null`).
    pub(in crate::body) fn element_address(
        &mut self,
        item: TyId,
        data: ValueId,
        offset: ValueId,
        place: PlaceTy,
        n: NodeId,
    ) -> Option<AddressId> {
        if !matches!(place, PlaceTy::Declared(_)) {
            return Some(self.address(AddressBase::Value(data), &[Step::Byte(offset)], place, n));
        }
        Some(match self.list_storage(item, n)? {
            ListStorage::Stored => {
                self.address(AddressBase::Value(data), &[Step::Byte(offset)], place, n)
            }
            ListStorage::Empty => self.new_slot(place, n),
            ListStorage::Dynamic(on) => {
                let place_ptr = self.e.place_ptr(place);
                let zero_sized = self.new_block(&[]);
                let stored = self.new_block(&[]);
                let done = self.new_block(&[place_ptr]);
                self.list_branch(on, zero_sized, stored, n);
                self.start(zero_sized);
                let slot = self.new_slot(place, n);
                let pointer = self.pointer(slot, n);
                self.jump(done, &[pointer], n);
                self.start(stored);
                let at = self.address(AddressBase::Value(data), &[Step::Byte(offset)], place, n);
                let pointer = self.pointer(at, n);
                self.jump(done, &[pointer], n);
                self.start(done);
                let chosen = self.block_params(done)[0];
                self.address(AddressBase::Value(chosen), &[], place, n)
            }
        })
    }
}
