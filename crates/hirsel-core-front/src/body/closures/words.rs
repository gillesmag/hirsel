use super::*;

/// The environment field follows the code pointer in a closure carrier.
/// Capture frames have their own explicitly spaced slots.
pub(super) enum WordOffset {
    Fixed(u64),
    Environment,
}

impl Cx<'_, '_, '_> {
    fn word_offset(&mut self, offset: WordOffset, n: NodeId) -> Option<ValueId> {
        match offset {
            WordOffset::Fixed(at) => self.konst(Ty::Scalar(Scalar::U64), at, n),
            WordOffset::Environment => {
                Some(self.layout_word(LayoutQuery::FieldSize(FieldTy::Fn), n))
            }
        }
    }
    pub(super) fn callable_word(
        &mut self,
        value: Option<ValueId>,
        offset: WordOffset,
        n: NodeId,
    ) -> Option<ValueId> {
        let base = value?;
        if !self.live() {
            return None;
        }
        let offset = self.word_offset(offset, n)?;
        let address = self.address(
            AddressBase::Value(base),
            &[Step::Byte(offset)],
            PlaceTy::Value(Ty::Ptr),
            n,
        );
        let result = self.value(Ty::Ptr);
        self.inst(
            Inst::Read {
                result,
                address,
                mode: ReadMode::Bits,
            },
            n,
        );
        Some(result)
    }

    pub(super) fn store_word(
        &mut self,
        base: ValueId,
        offset: WordOffset,
        value: ValueId,
        n: NodeId,
    ) {
        let offset = self.word_offset(offset, n).unwrap();
        let address = self.address(
            AddressBase::Value(base),
            &[Step::Byte(offset)],
            PlaceTy::Value(Ty::Ptr),
            n,
        );
        self.inst(Inst::Store { address, value }, n);
    }
}
