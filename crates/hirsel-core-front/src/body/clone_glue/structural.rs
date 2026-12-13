use super::*;

impl Derive<'_> {
    pub(super) fn structural_clone_allowed(
        &self,
        ty: TypeId,
        allow_hooks: bool,
    ) -> Result<(), &'static str> {
        fn row(
            types: &[hirsel_core_layout::Row],
            id: u32,
            seen: &mut Vec<u32>,
            allow_hooks: bool,
        ) -> bool {
            if seen.contains(&id) {
                return false;
            }
            seen.push(id);
            let shape = &types[id as usize];
            if shape.clone.is_some() {
                return !allow_hooks;
            }
            let slots = shape.name.starts_with("core@1/")
                && shape
                    .name
                    .split('[')
                    .next()
                    .is_some_and(|n| n.ends_with("/Slots"));
            if slots
                || shape.finalizer.is_some() && shape.repr != hirsel_core_layout::Repr::Resource
            {
                return true;
            }
            match &shape.body {
                ShapeBody::Record(fs) => fs.iter().any(|f| field(types, &f.ty, seen, allow_hooks)),
                ShapeBody::Variant(cs) => cs.iter().any(|c| {
                    c.fields
                        .iter()
                        .any(|f| field(types, &f.ty, seen, allow_hooks))
                }),
            }
        }
        fn field(
            types: &[hirsel_core_layout::Row],
            ty: &FieldTy,
            seen: &mut Vec<u32>,
            allow_hooks: bool,
        ) -> bool {
            match ty {
                FieldTy::SealedBuilder(_) => true,
                FieldTy::Inline(t)
                | FieldTy::Box(t)
                | FieldTy::Rc(t)
                | FieldTy::Arc(t)
                | FieldTy::Shared(t)
                | FieldTy::RegionRef(t)
                | FieldTy::Link(t) => row(types, t.0, seen, allow_hooks),
                FieldTy::Seq(x)
                | FieldTy::Columns(x)
                | FieldTy::Array(x, _)
                | FieldTy::View(x)
                | FieldTy::Mut(x)
                | FieldTy::FixedSpan(x)
                | FieldTy::SeqSpan(x)
                | FieldTy::IndexedSpan(x)
                | FieldTy::Locator(x) => field(types, x, seen, allow_hooks),
                FieldTy::Map(k, v) => {
                    field(types, k, seen, allow_hooks) || field(types, v, seen, allow_hooks)
                }
                FieldTy::Scalar(_)
                | FieldTy::Vector(_)
                | FieldTy::Ptr(_)
                | FieldTy::BorrowMut(_)
                | FieldTy::Descriptor(_)
                | FieldTy::CodeSlot(_)
                | FieldTy::Fn(_)
                | FieldTy::OwnFn(_)
                | FieldTy::ScopedFn(_)
                | FieldTy::Dest
                | FieldTy::Writer
                | FieldTy::Code(_)
                | FieldTy::Handle(_)
                | FieldTy::Text
                | FieldTy::FrozenBytes => false,
            }
        }
        if row(&self.module.types, ty.0, &mut vec![], allow_hooks) {
            Err("core-declared clone bodies for slot storage and core finalizers are not built")
        } else {
            Ok(())
        }
    }
}
