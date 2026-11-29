//! `code.revision`: the read of a PROG-9 descriptor's revision carrier.
use super::*;

impl<'c, 'a> Cx<'c, 'a, '_> {
    /// The address the word at `offset` in `descriptor` names. A descriptor
    /// holds its code and its revision carrier as their distances from itself,
    /// so its bytes are the same wherever the program is loaded.
    pub(super) fn descriptor_target(
        &mut self,
        descriptor: ValueId,
        offset: u64,
        n: NodeId,
    ) -> Option<ValueId> {
        let word = Ty::Scalar(Scalar::U64);
        let distance = self.descriptor_word(descriptor, offset, word, n)?;
        let base = self.reinterpret(descriptor, Ty::Ptr, word, n)?;
        let (address, _) = self.list_arith(ArithOp::Add, ArithMode::Wrapping, base, distance, n);
        self.reinterpret(address, word, Ty::Ptr, n)
    }

    /// `code.revision(s)`: the descriptor's third word names the function's
    /// revision carrier, a length word then the revision's 32 bytes, which
    /// the link defines from the program's reach; a unit linked without it
    /// keeps its own zero carrier, and the result is None.
    pub(super) fn runtime_code_revision(
        &mut self,
        value: ValueId,
        result: TyId,
        n: NodeId,
    ) -> Option<ValueId> {
        let (descriptor, _) = self.code_descriptor(value, n)?;
        let carrier = self.descriptor_target(descriptor, 16, n)?;
        let word = Ty::Scalar(Scalar::U64);
        let length = self.descriptor_word(carrier, 0, word, n)?;
        let TyKind::Adt(_, arguments) = self.t.kind(result).clone() else {
            self.gap(
                n,
                "a code revision that is not a declared type is not built",
            );
            return None;
        };
        let payload = arguments[0];
        let id = self.runtime_type(result, n)?;
        let to = self.new_slot(PlaceTy::Declared(id), n);
        let none = self.runtime_compare(word, length, 0, n)?;
        let yes = self.new_block(&[]);
        let no = self.new_block(&[]);
        let join = self.new_block(&[]);
        self.runtime_branch(none, no, yes, n);
        self.start(yes);
        self.inst(
            Inst::SetCase {
                address: to,
                case: 1,
            },
            n,
        );
        let at = self.runtime_field(to, &[Step::CaseField { case: 1, field: 0 }], payload, n)?;
        // A non-owning `Bytes` `{bytes, length, 0}` over the static carrier.
        let eight = self.konst(word, 8, n)?;
        let bytes = self.address(
            AddressBase::Value(carrier),
            &[Step::Byte(eight)],
            PlaceTy::Value(Ty::Scalar(Scalar::U8)),
            n,
        );
        let bytes = self.pointer(bytes, n);
        let zero = self.konst(word, 0, n)?;
        let view = self.pointer(at, n);
        self.sequence_word(view, 0, Ty::Ptr, bytes, n);
        self.sequence_word(view, 8, word, length, n);
        self.sequence_word(view, 16, word, zero, n);
        self.jump(join, &[], n);
        self.start(no);
        self.inst(
            Inst::SetCase {
                address: to,
                case: 0,
            },
            n,
        );
        self.jump(join, &[], n);
        self.start(join);
        Some(self.pointer(to, n))
    }
}
