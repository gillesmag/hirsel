use super::*;

/// The environment field follows the code pointer in a closure carrier.
/// Capture frames have their own explicitly spaced slots.
pub(super) enum WordOffset {
    Code,
    Fixed(u64),
    Environment,
}

impl Cx<'_, '_, '_> {
    fn word_offset(&mut self, offset: WordOffset, n: NodeId) -> Option<ValueId> {
        match offset {
            WordOffset::Code => self.konst(Ty::Scalar(Scalar::U64), 0, n),
            WordOffset::Fixed(at) => self.konst(Ty::Scalar(Scalar::U64), at, n),
            WordOffset::Environment => Some(self.layout_word(
                LayoutQuery::FieldSize(FieldTy::Handle(hirsel_core_layout::Handle::Causes)),
                n,
            )),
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
        let mode = if matches!(offset, WordOffset::Code) {
            ReadMode::ClosureCode
        } else {
            ReadMode::Bits
        };
        let offset = self.word_offset(offset, n)?;
        let address = self.address(
            AddressBase::Value(base),
            &[Step::Byte(offset)],
            PlaceTy::Value(Ty::Ptr),
            n,
        );
        Some(self.callable_pointer(address, mode, n))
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
