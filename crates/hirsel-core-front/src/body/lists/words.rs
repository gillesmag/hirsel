//! Word widths: the 16-, 32- and 64-bit integer reads of byte lists and Inline arrays.
use super::*;

impl Cx<'_, '_, '_> {
    pub(super) fn word_scalar(&mut self, ty: TyId, n: NodeId) -> Option<Scalar> {
        match *self.t.kind(ty) {
            TyKind::Scalar(
                s @ (Scalar::U16
                | Scalar::U32
                | Scalar::U64
                | Scalar::I16
                | Scalar::I32
                | Scalar::I64),
            ) => Some(s),
            _ => {
                self.refuse("SEM-4", n, "a word must be a 16-, 32- or 64-bit integer");
                None
            }
        }
    }

    pub(super) fn word_order(
        &mut self,
        word: ValueId,
        ty: Ty,
        big_endian: bool,
        n: NodeId,
    ) -> ValueId {
        if !big_endian {
            return word;
        }
        let result = self.value(ty);
        self.inst(
            Inst::ScalarUnary {
                result,
                op: hirsel_core_ir::ScalarUnaryOp::SwapBytes,
                operand: word,
            },
            n,
        );
        result
    }

    /// SEM-4: keep the checked end and unsigned bound in one predicate.
    pub(super) fn require_word_range(
        &mut self,
        at: ValueId,
        len: ValueId,
        scalar: Scalar,
        n: NodeId,
    ) -> Option<()> {
        let width = self.konst(Ty::Scalar(Scalar::U64), scalar.size(), n)?;
        let (end, overflow) = self.list_arith(ArithOp::Add, ArithMode::Checked, at, width, n);
        let no_overflow = self.emit_unary(UnaryOp::Not, BOOL, overflow, n)?;
        let within = self.list_compare(CompareOp::Le, end, len, n);
        let valid = self.list_bool(BinaryOp::BitAnd, no_overflow, within, n);
        self.list_require_element(valid, n);
        Some(())
    }

    pub(super) fn read_word(
        &mut self,
        data: ValueId,
        at: ValueId,
        scalar: Scalar,
        big_endian: bool,
        n: NodeId,
    ) -> ValueId {
        let ty = Ty::Scalar(scalar);
        let address = self.address(
            AddressBase::Value(data),
            &[Step::Byte(at)],
            PlaceTy::Value(ty),
            n,
        );
        let word = self.read_bits(address, ty, n);
        self.word_order(word, ty, big_endian, n)
    }

    pub(in crate::body) fn list_word(
        &mut self,
        header: ValueId,
        at: ValueId,
        result: TyId,
        big_endian: bool,
        n: NodeId,
    ) -> Option<ValueId> {
        if !self.live() {
            return None;
        }
        let word = self.word_scalar(result, n)?;
        let carrier = self.list_carrier(scalar(Scalar::U8), n)?;
        let len = self.carrier_word(header, carrier, SeqWord::Len, n);
        self.require_word_range(at, len, word, n)?;
        let data = self.carrier_word(header, carrier, SeqWord::Data, n);
        Some(self.read_word(data, at, word, big_endian, n))
    }

    /// SEM-4: the word width of an Inline byte array access, after its range
    /// check; an array shorter than the word raises Bounds statically.
    pub(super) fn inline_word_range(
        &mut self,
        array: TyId,
        at: ValueId,
        word: TyId,
        n: NodeId,
    ) -> Option<Scalar> {
        let len = match *self.t.kind(array) {
            TyKind::Array(item, len) if item == scalar(Scalar::U8) => len,
            _ => {
                self.refuse(
                    "SEM-4",
                    n,
                    "an Inline word access takes an Inline array of u8",
                );
                return None;
            }
        };
        let scalar = self.word_scalar(word, n)?;
        if len < scalar.size() {
            let cleanup = self.fail_to(n);
            self.end(
                Terminator::Raise {
                    cause: hirsel_core_ir::RaiseCause::Bounds,
                    cleanup,
                },
                Some(n),
            );
            return None;
        }
        let bound = self.konst(Ty::Scalar(Scalar::U64), len, n)?;
        self.require_word_range(at, bound, scalar, n)?;
        Some(scalar)
    }
}
