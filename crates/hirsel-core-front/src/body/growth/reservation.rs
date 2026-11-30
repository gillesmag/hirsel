use super::*;
use hirsel_core_ir::residue::reservation::{ByteCount, Reservation, ReservedBytes};

impl Cx<'_, '_, '_> {
    /// Only a plain whole-call view has a stable length across the reserve.
    fn view_length(&self, header: ValueId) -> Option<ByteCount> {
        let sig = &self.e.module.signatures[self.emitted?.index()];
        let params = self.b.blocks[0].params.get(&self.b.pools.values)?;
        let i = params
            .iter()
            .position(|v| *v == header)?
            .checked_sub(usize::from(sig.dest.is_some()))?;
        matches!(
            sig.params.get(i),
            Some(Param::Address {
                loan: Loan::View,
                ..
            })
        )
        .then_some(ByteCount::ViewLength(header))
    }

    pub(in crate::body) fn reserved_count(&self, v: ValueId) -> ByteCount {
        if let Some((
            FillWord::Used,
            PlaceChain {
                root: AddressBase::Value(header),
                steps,
            },
        )) = self.growth.words.get(&v)
            && steps.is_empty()
            && let Some(count) = self.view_length(*header)
        {
            return count;
        }
        if let Some(bits) = self.open.iter().rev().find_map(|row| match *row {
            Inst::Const { result, bits } if result == v => Some(bits),
            _ => None,
        }) {
            return ByteCount::Constant(bits);
        }
        ByteCount::Value(v)
    }

    /// Decompose only checked u64 additions in the active block. Other values
    /// still identify their exact SSA width, even when their derivation is opaque.
    pub(in crate::body) fn reserved_sum(&self, total: ValueId) -> ReservedBytes {
        let mut sum = ReservedBytes::default();
        let mut left = total;
        for row in self.open.iter().rev() {
            match *row {
                Inst::Binary {
                    result,
                    op: BinaryOp::Add,
                    left: a,
                    right: b,
                    ..
                } if result == left => {
                    sum.add(self.reserved_count(b));
                    left = a;
                }
                Inst::Const { result, bits } if result == left => {
                    sum.add(ByteCount::Constant(bits));
                    return sum;
                }
                _ => {}
            }
        }
        sum.add(self.reserved_count(left));
        sum
    }

    // Reborrowing a whole mutable formal makes a fresh pointer to its entry
    // address. Preserve the SSA identity of projections we cannot equate.
    fn reservation_owner(&self, header: ValueId) -> AddressBase {
        let place = self.place_chain(header);
        if place.steps.is_empty() {
            place.root
        } else {
            AddressBase::Value(header)
        }
    }

    pub(in crate::body) fn remember_room(&mut self, owner: ValueId, bytes: ReservedBytes) {
        self.growth.reservation = self.cur.map(|block| Reservation {
            owner: self.reservation_owner(owner),
            bytes,
            block,
            next: self.open.len(),
        });
    }

    pub(in crate::body) fn reserved_append(
        &mut self,
        owner: ValueId,
        source: ValueId,
    ) -> Option<ReservedBytes> {
        let mut bytes = self.continuing_room(owner)?;
        bytes.consume(self.view_length(source)?).then_some(bytes)
    }

    pub(in crate::body) fn continuing_room(&mut self, owner: ValueId) -> Option<ReservedBytes> {
        let region = self.growth.reservation.take()?;
        region
            .continues(self.reservation_owner(owner), self.cur?, &self.open, |v| {
                matches!(self.reserved_count(v), ByteCount::ViewLength(_))
            })
            .then_some(region.bytes)
    }
}
