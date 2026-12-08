use super::*;
use hirsel_core_ir::StaticId;

impl Substitution<'_> {
    pub(super) fn composite_codec(
        &mut self,
        of: &DefPath,
        mut rows: codec_glue::Rows,
        available: impl Fn(&Module, TypeId) -> bool,
    ) -> Option<FuncId> {
        rows.tuple = self.ty(rows.tuple);
        for part in &mut rows.parts {
            part.ty = self.ty(part.ty);
        }
        if !rows.parts.iter().all(|p| available(self.module, p.ty)) {
            return None;
        }
        rows.codec = self.ty(rows.codec);
        rows.decoded = self.ty(rows.decoded);
        rows.written = self.ty(rows.written);
        rows.bytes = self.ty(rows.bytes);
        rows.output = self.ty(rows.output);
        rows.schema = self.ty(rows.schema);
        for part in &mut rows.parts {
            part.codec = self.ty(part.codec);
            part.decoded = self.ty(part.decoded);
        }
        Some(codec_glue::row(
            self.module,
            of,
            &rows,
            codec_glue::CodecOp::Of,
        ))
    }

    pub(super) fn descriptor_adapter_key(&mut self, raw: FuncId, packed: bool) -> InstanceKey {
        // Only the adapter's name needs the raw key here. Specialize the raw
        // signature from the adapter body, which has its call's ABI recipe.
        let instance = self.module.functions[raw.index()].instance;
        let raw_key = self.module.instances[instance.index()].clone();
        let mut key = self.call_key(raw_key, &self.call_names[&raw]);
        let owner = self
            .module
            .identity(self.module.functions[self.owner.index()].instance);
        let adapter = if packed { "$pack_export" } else { "$callable" };
        key.definition
            .item_mut()
            .name
            .push_str(&format!("{adapter}[instance:{}]", owner.symbol()));
        key
    }

    /// A `descriptor` of the generic body in the instance: its function,
    /// identity bytes and spawn rows substituted.
    pub(super) fn descriptor_ref(
        &mut self,
        inst: &mut Inst,
        template: &GenericTemplate,
    ) -> Result<(), String> {
        let Inst::DescriptorRef {
            function,
            identity,
            spawn,
            ..
        } = inst
        else {
            unreachable!("a descriptor")
        };
        if let Some(recipe) = template.descriptors.functions.get(function) {
            *identity = self.descriptor_bytes(recipe)?;
        }
        *function = self.function(*function);
        *spawn = spawn.map(|t| hirsel_core_ir::SpawnTypes {
            x: self.ty(t.x),
            r: self.ty(t.r),
        });
        Ok(())
    }

    pub(super) fn descriptor_bytes(
        &mut self,
        recipe: &crate::identity::DescriptorRecipe,
    ) -> Result<StaticId, String> {
        let bytes = recipe
            .render(&self.names)
            .ok_or("a described instance's type argument names a region")?;
        Ok(self.static_row(bytes))
    }

    /// A `CarrierKind::Static` or constant of a `code.type_text` site: this instance's
    /// text, or its length.
    pub(super) fn type_text(
        &mut self,
        inst: &mut Inst,
        template: &GenericTemplate,
    ) -> Result<(), String> {
        let sites = &template.descriptors.type_texts;
        let site = match inst {
            Inst::Carrier {
                to,
                kind: hirsel_core_ir::CarrierKind::Static { .. },
            } => sites.iter().find(|s| s.carrier == *to),
            Inst::Const { result, .. } => sites.iter().find(|s| s.length == *result),
            _ => return Ok(()),
        };
        let Some(site) = site else {
            return Ok(());
        };
        let text = site
            .recipe
            .render_text(&self.names)
            .ok_or("a type text's type argument names a region")?;
        match inst {
            Inst::Carrier {
                kind: hirsel_core_ir::CarrierKind::Static { data, .. },
                ..
            } => *data = self.static_row(text.into_bytes()),
            Inst::Const { bits, .. } => *bits = text.len() as u64,
            _ => unreachable!(
                "locally recorded descriptor placeholders are static carriers or length constants"
            ),
        }
        Ok(())
    }

    fn static_row(&mut self, bytes: Vec<u8>) -> StaticId {
        let row = self
            .module
            .statics
            .iter()
            .position(|row| row.literal_bytes() == Some(bytes.as_slice()));
        if let Some(row) = row {
            hirsel_core_ir::StaticId(row as u32)
        } else {
            let row = hirsel_core_ir::StaticId(self.module.statics.len() as u32);
            self.module
                .statics
                .push(hirsel_core_ir::Static::Bytes { align: 1, bytes });
            row
        }
    }
}

impl Substitution<'_> {
    pub(super) fn substitute_shape_fields(
        &mut self,
        old: TypeId,
        row: TypeId,
        shape: &mut hirsel_core_layout::Shape,
    ) {
        shape.held = shape.held.take().map(|held| self.field(&held, false));
        std::sync::Arc::make_mut(&mut self.module.types[row.index()]).held = shape.held.clone();
        let compact = matches!(shape.repr, hirsel_core_layout::Repr::Compact(_));
        // The generic row states a hint per field, or none: then no instance
        // of it states one either (`Shapes::presentation`).
        let structural = self.type_names[&old].structural;
        let stated = !shape.presentation.fields.is_empty();
        let mut position = 0;
        let mut hints = Vec::new();
        let mut fields = |fields: &mut Vec<hirsel_core_layout::Field>, s: &mut Self| {
            for x in fields {
                use hirsel_core_layout::show::Hint;
                let hint = shape
                    .presentation
                    .fields
                    .get(position)
                    .unwrap_or(&Hint::Layout);
                if stated {
                    hints.push(s.presentation_hint(&x.ty, hint));
                }
                position += 1;
                x.ty = s.field(&x.ty, compact);
                if structural
                    && shape.repr == hirsel_core_layout::Repr::Own
                    && scoped_field(&x.ty, s.module)
                {
                    shape.repr = hirsel_core_layout::Repr::Scoped;
                }
            }
        };
        match &mut shape.body {
            ShapeBody::Record(xs) => fields(xs, self),
            ShapeBody::Variant(cases) => cases.iter_mut().for_each(|c| fields(&mut c.fields, self)),
        }
        if let Some(old) = &self.module.types[old.index()].held.clone() {
            shape.presentation.value = self.presentation_hint(old, &shape.presentation.value);
        }
        shape.presentation.fields(hints);
    }

    fn presentation_hint(
        &self,
        field: &FieldTy,
        hint: &hirsel_core_layout::show::Hint,
    ) -> hirsel_core_layout::show::Hint {
        use hirsel_core_layout::show::Hint;
        match (field, hint) {
            (FieldTy::Inline(id), Hint::Layout)
                if let Some(i) = self
                    .parameters
                    .iter()
                    .position(|p| *p == Some(TypeId(id.0))) =>
            {
                self.module.types[self.arguments[i].index()]
                    .presentation
                    .value
                    .clone()
            }
            (
                FieldTy::Seq(element) | FieldTy::Array(element, _),
                Hint::Element(_) | Hint::Layout,
            ) => Hint::element(self.presentation_hint(element, hint.element_hint())),
            (FieldTy::View(field), _) => self.presentation_hint(field, hint),
            _ => hint.clone(),
        }
    }
}

fn scoped_field(field: &FieldTy, module: &Module) -> bool {
    match field {
        FieldTy::ScopedFn(_)
        | FieldTy::Dest
        | FieldTy::Writer
        | FieldTy::View(_)
        | FieldTy::Ptr(_) => true,
        FieldTy::Inline(row) => module.types[row.index()].repr == hirsel_core_layout::Repr::Scoped,
        FieldTy::Array(element, _) => scoped_field(element, module),
        _ => false,
    }
}
