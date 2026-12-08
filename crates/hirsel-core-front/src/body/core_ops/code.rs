//! `code.identity`, `code.revision` and `code.type_text`: reads of PROG-9 texts.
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

    /// `code.type_text(x)`: the PROG-9 text of `x`'s type as a static Bytes
    /// view. A type naming this body's type parameters is rendered per
    /// instance: the template patches the static and its length.
    pub(super) fn runtime_code_type_text(
        &mut self,
        ty: TyId,
        result: TyId,
        n: NodeId,
    ) -> Option<ValueId> {
        if !self.live() {
            return None;
        }
        let Some(recipe) = crate::identity::type_text_recipe(&self.p.decls, &self.t, ty) else {
            self.refuse(
                "PROG-9",
                n,
                "code.type_text requires a type without regions",
            );
            return None;
        };
        let bytes = self.value(Ty::Ptr);
        let length = self.value(Ty::Scalar(Scalar::U64));
        let (data, bits) = if crate::types::has_param(&self.t, ty) {
            self.descriptor_recipes
                .type_texts
                .push(crate::body::templates::TypeTextSite {
                    data: bytes,
                    length,
                    recipe,
                });
            (self.e.static_bytes(&[0]), 1)
        } else {
            let text = recipe.render_text(&[]).expect("closed type text");
            (self.e.static_bytes(text.as_bytes()), text.len() as u64)
        };
        self.inst(
            Inst::ReadStatic {
                result: bytes,
                data,
            },
            n,
        );
        self.inst(
            Inst::Const {
                result: length,
                bits,
            },
            n,
        );
        let value = self.identity_carrier(bytes, length, result, n)?;
        self.temp(result, Some(value));
        Some(value)
    }

    /// `code.identity(s)`: the bytes after `s`'s descriptor's three words, as
    /// a view.
    pub(super) fn runtime_code_identity(
        &mut self,
        value: ValueId,
        result: TyId,
        n: NodeId,
    ) -> Option<ValueId> {
        let (descriptor, length) = self.code_descriptor(value, n)?;
        let offset = self.konst(Ty::Scalar(Scalar::U64), 24, n)?;
        let at = self.address(
            AddressBase::Value(descriptor),
            &[Step::Byte(offset)],
            PlaceTy::Value(Ty::Scalar(Scalar::U8)),
            n,
        );
        let bytes = self.pointer(at, n);
        let Some(value) = self.identity_carrier(bytes, length, result, n) else {
            self.gap(n, "StaticFn identity carrier is not built");
            return None;
        };
        self.temp(result, Some(value));
        Some(value)
    }

    /// A `Bytes` view `{bytes, length, 0}` of static identity bytes.
    pub(super) fn identity_carrier(
        &mut self,
        bytes: ValueId,
        length: ValueId,
        result: TyId,
        n: NodeId,
    ) -> Option<ValueId> {
        // A generic `identity[F]` result keeps its anchor on the StaticFn
        // parameter.  The carrier layout is still the ordinary Bytes row, so
        // erase only that semantic anchor when asking the emitter for storage.
        let bare = self.bare(result);
        let id = self
            .e
            .type_row(self.p, &mut self.t, result)
            .or_else(|| self.e.type_row(self.p, &mut self.t, bare));
        let Some(id) = id else {
            self.gap(n, "runtime operand layout is not built");
            return None;
        };
        let to = self.new_slot(PlaceTy::Declared(id), n);
        let zero = self.konst(Ty::Scalar(Scalar::U64), 0, n)?;
        let carrier = self.pointer(to, n);
        self.sequence_word(carrier, 0, Ty::Ptr, bytes, n);
        self.sequence_word(carrier, 8, Ty::Scalar(Scalar::U64), length, n);
        self.sequence_word(carrier, 16, Ty::Scalar(Scalar::U64), zero, n);
        Some(self.pointer(to, n))
    }
}
