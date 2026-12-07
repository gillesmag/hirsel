use super::*;

impl<T: TyRead> Shapes<'_, T> {
    /// Finish `ty`'s row `r`. `held` is how a holder writes a field of `ty` when that
    /// is not `Inline(r)`, which a substituted generic row writes the same (FORM #109).
    /// Each branch of [`Self::shape`] states it from the field it built, so it is not
    /// derived again per row: it is [`Self::field`] of `ty` (asserted in checked builds).
    pub(super) fn fill(
        &mut self,
        r: TypeRef,
        ty: TyId,
        repr: LRepr,
        body: Body,
        finalizer: Option<FuncRef>,
        held: Option<FieldTy>,
    ) -> Option<TypeRef> {
        let presentation = if self.module {
            self.presentation(ty, &body)
        } else {
            Default::default()
        };
        let shape = Row::make_mut(&mut self.shapes[r.index()]);
        shape.presentation = presentation;
        shape.repr = repr;
        shape.body = body;
        shape.finalizer = finalizer;
        word_carriage(self.shapes, r.index());
        #[cfg(debug_assertions)]
        {
            let saved_demands = self.demands.take();
            let rows = self.shapes.len();
            let sigs = self.signatures.len();
            let derived = match self.field(ty) {
                Some(FieldTy::Inline(x)) if x == r => None,
                derived => derived,
            };
            self.demands = saved_demands;
            assert_eq!(held, derived, "held of {}", self.shapes[r.index()].name);
            assert_eq!(rows, self.shapes.len(), "deriving held adds no row");
            assert_eq!(sigs, self.signatures.len(), "deriving held adds no sig");
        }
        #[cfg(not(debug_assertions))]
        let _ = ty;
        Row::make_mut(&mut self.shapes[r.index()]).held = held;
        Some(r)
    }

    fn presentation(&mut self, ty: TyId, body: &Body) -> hirsel_core_layout::show::Presentation {
        use hirsel_core_layout::show::{Hint, Presentation};
        let mut presentation = Presentation {
            value: self.hint(ty),
            fields: vec![],
        };
        if matches!(presentation.value, Hint::Fixed(_)) {
            return presentation;
        }
        // A generic row keeps one hint per field, so its substitution can tell
        // it from a row that states none (a role type, a mismatched body) and
        // writes each instance as the row built here for the instance's type.
        let generic = has_param(&*self.types, ty);
        let mut state = |fields: Vec<Hint>| {
            if generic {
                presentation.fields = fields;
            } else {
                presentation.fields(fields);
            }
        };
        match self.types.kind(ty).clone() {
            TyKind::Tuple(items) => {
                state(items.into_iter().map(|item| self.hint(item)).collect());
            }
            TyKind::Adt(decl, arguments) if self.decls[decl.index()].role.is_none() => {
                let (fields, declarations) = match (body, &self.decls[decl.index()].body) {
                    (Body::Record(fields), DeclBody::Record(decls)) => {
                        (fields.len(), decls.iter().collect::<Vec<_>>())
                    }
                    (Body::Variant(cases), DeclBody::Variant(decls)) => (
                        cases.iter().map(|c| c.fields.len()).sum(),
                        decls.iter().flat_map(|c| &c.fields).collect(),
                    ),
                    _ => return presentation,
                };
                if fields == declarations.len() {
                    let hints = declarations
                        .into_iter()
                        .map(|decl| {
                            let item = subst(self.types, decl.ty, &arguments);
                            self.hint(item)
                        })
                        .collect();
                    state(hints);
                }
            }
            _ => {}
        }
        presentation
    }

    fn hint(&self, ty: TyId) -> hirsel_core_layout::show::Hint {
        use hirsel_core_layout::show::Hint;
        match self.types.kind(ty) {
            TyKind::View(inner) | TyKind::Anchored(inner, _) => self.hint(*inner),
            TyKind::Array(inner, _) => Hint::element(self.hint(*inner)),
            TyKind::Fn(..) => Hint::Fixed("<fn>".into()),
            TyKind::Adt(d, args) => {
                let decl = &self.decls[d.index()];
                let opaque = || Hint::Fixed(format!("<{}>", decl.path.0.name));
                match decl.role {
                    Some(Role::String) => Hint::String,
                    Some(Role::List) => Hint::element(self.hint(args[0])),
                    Some(Role::Box) => Hint::Layout,
                    Some(Role::Secret) => Hint::Fixed("[secret]".into()),
                    // Its locator reads the bytes it names.
                    Some(Role::Text) => Hint::Layout,
                    Some(Role::Capability) if decl.path.is_core("core.Cred") => {
                        Hint::Fixed("[secret]".into())
                    }
                    Some(_) => opaque(),
                    None if decl.path.is_core("core.Capacity") => Hint::Fixed("Capacity".into()),
                    None if decl.opaque || decl.repr == Repr::Region || decl.compact.is_some() => {
                        opaque()
                    }
                    None => Hint::Layout,
                }
            }
            _ => Hint::Layout,
        }
    }
}
