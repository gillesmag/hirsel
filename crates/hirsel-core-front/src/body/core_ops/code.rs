use super::*;
use hirsel_core_ir::CarrierKind;

impl<'c, 'a> Cx<'c, 'a, '_> {
    pub(super) fn runtime_code_revision(
        &mut self,
        value: ValueId,
        result: TyId,
        n: NodeId,
    ) -> Option<ValueId> {
        let descriptor = self.code_descriptor(value, n)?;
        let word = Ty::Scalar(Scalar::U64);
        let TyKind::Adt(_, arguments) = self.t.kind(result).clone() else {
            self.gap(
                n,
                "a code revision that is not a declared type is not built",
            );
            return None;
        };
        let payload = arguments[0];
        let payload_id = self.runtime_type(self.bare(payload), n)?;
        let rev = self.new_slot(PlaceTy::Declared(payload_id), n);
        self.inst(
            Inst::Carrier {
                to: rev,
                kind: CarrierKind::DescriptorRevision { descriptor },
            },
            n,
        );
        let len_at = self.address(
            AddressBase::Address(rev),
            &[Step::Seq(SeqWord::Len)],
            PlaceTy::Value(word),
            n,
        );
        let length = self.read_bits(len_at, word, n);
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
        self.inst(
            Inst::Copy {
                to: at,
                from: rev,
                len: hirsel_core_ir::CopyLen::Whole,
                transfer: Transfer::Move,
            },
            n,
        );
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
        let to = self.identity_carrier_slot(result, n)?;
        let (data, len) = if crate::types::has_param(&self.t, ty) {
            self.descriptor_recipes.type_texts.insert(to, recipe);
            (self.e.static_bytes(&[0]), 1)
        } else {
            let text = recipe.render_text(&[]).expect("closed type text");
            (self.e.static_bytes(text.as_bytes()), text.len() as u64)
        };
        self.inst(
            Inst::Carrier {
                to,
                kind: CarrierKind::Static { data, len },
            },
            n,
        );
        let value = self.pointer(to, n);
        self.temp(result, Some(value));
        Some(value)
    }

    pub(super) fn runtime_code_identity(
        &mut self,
        value: ValueId,
        result: TyId,
        n: NodeId,
    ) -> Option<ValueId> {
        let descriptor = self.code_descriptor(value, n)?;
        let Some(to) = self.identity_carrier_slot(result, n) else {
            self.gap(n, "StaticFn identity carrier is not built");
            return None;
        };
        self.inst(
            Inst::Carrier {
                to,
                kind: CarrierKind::DescriptorIdentity { descriptor },
            },
            n,
        );
        let value = self.pointer(to, n);
        self.temp(result, Some(value));
        Some(value)
    }

    fn identity_carrier_slot(&mut self, result: TyId, n: NodeId) -> Option<AddressId> {
        let bare = self.bare(result);
        let id = self
            .e
            .type_row(self.p, &mut self.t, result)
            .or_else(|| self.e.type_row(self.p, &mut self.t, bare));
        let Some(id) = id else {
            self.gap(n, "runtime operand layout is not built");
            return None;
        };
        Some(self.new_slot(PlaceTy::Declared(id), n))
    }
}

impl Cx<'_, '_, '_> {
    pub(in crate::body) fn runtime_code_callable(
        &mut self,
        value: ValueId,
        result: TyId,
        n: NodeId,
    ) -> Option<ValueId> {
        let code = if let Some(&(function, _, _)) = self.static_fns.get(&value) {
            let sig = self.e.module.functions[function.index()].signature;
            let fn_ty = self.e.fn_ptr(sig);
            let code = self.value(fn_ty);
            self.inst(
                Inst::FunctionRef {
                    result: code,
                    function,
                },
                n,
            );
            code
        } else {
            let val_ty = self.b.values[value.index()];
            let Some(Pointee::Descriptor(sig)) = self.e.pointee_of(val_ty).cloned() else {
                self.gap(n, "StaticFn callable carriage is not built");
                return None;
            };
            let fn_ty = self.e.fn_ptr(sig);
            let at = self.address(AddressBase::Value(value), &[], PlaceTy::Value(fn_ty), n);
            self.callable_pointer(at, ReadMode::DescriptorCode, fn_ty, n)
        };
        self.temp(result, Some(code));
        Some(code)
    }
}
