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
        let place = match self.rep(item) {
            Ok(rep) => rep
                .stored()
                .unwrap_or(PlaceTy::Value(Ty::Scalar(Scalar::U8))),
            Err(what) => {
                self.gap(n, what);
                return None;
            }
        };
        let at = self.element_address(item, header, carrier, index, place, n)?;
        Some(self.pointer(at, n))
    }

    pub(in crate::body) fn element_address(
        &mut self,
        item: TyId,
        header: ValueId,
        carrier: TypeId,
        index: ValueId,
        place: PlaceTy,
        n: NodeId,
    ) -> Option<AddressId> {
        let storage = self.list_storage(item, n)?;
        if matches!(storage, ListStorage::Empty) {
            return Some(self.new_slot(place, n));
        }
        if !matches!(place, PlaceTy::Declared(_)) {
            return Some(self.carrier_deref_index(header, carrier, index, place, n));
        }
        Some(match storage {
            ListStorage::Stored => self.carrier_deref_index(header, carrier, index, place, n),
            ListStorage::Empty => unreachable!("handled above"),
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
                let at = self.carrier_deref_index(header, carrier, index, place, n);
                let pointer = self.pointer(at, n);
                self.jump(done, &[pointer], n);
                self.start(done);
                let chosen = self.block_params(done)[0];
                self.address(AddressBase::Value(chosen), &[], place, n)
            }
        })
    }
}
