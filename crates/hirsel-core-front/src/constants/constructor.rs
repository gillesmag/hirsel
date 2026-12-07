use super::*;

impl ConstCx<'_, '_> {
    pub(super) fn construct(
        &mut self,
        n: NodeId,
        head: NodeId,
        args: &[NodeId],
        want: Option<TyId>,
        active: bool,
    ) -> Option<ConstValue> {
        let item = self.p.item(self.at);
        let target = self.p.target(self.at, head).cloned()?;
        let (d, case, ty) = match target {
            Target::Definition(id) => {
                let Some(Def::Type(d)) = self.p.by_definition[id.0 as usize] else {
                    return self.fail(n, "a constant expression cannot call a function");
                };
                let ty = match want {
                    Some(ty) if matches!(self.p.types.kind(ty), TyKind::Adt(e, _) if *e == d) => {
                        Some(ty)
                    }
                    _ if self.p.decls[d.index()].generics.is_empty() => {
                        Some(self.p.types.mk(TyKind::Adt(d, vec![])))
                    }
                    _ => None,
                };
                (d, None, ty)
            }
            Target::ContextualConstructor { name, module } => {
                let source = &self.p.modules[self.at.module as usize];
                let from = source.id;
                let tests = self.p.index.is_test_source(source.source);
                let text = self.p.index.symbols.text(name);
                if let Some(ty) = want {
                    let TyKind::Adt(d, _) = *self.p.types.kind(ty) else {
                        return self.mismatch(n, "constant constructor has another type");
                    };
                    let visible = self.p.index.constructor_candidates(from, name, module, tests).any(|id| {
                        matches!(self.p.by_definition[id.0 as usize], Some(Def::Type(e)) if e == d)
                    });
                    if !visible {
                        return self.fail(n, "constant constructor is not visible");
                    }
                    let decl = &self.p.decls[d.index()];
                    let case = match &decl.body {
                        DeclBody::Record(_) if decl.path.0.name == text => None,
                        DeclBody::Variant(cs) => {
                            let Some(i) = cs.iter().position(|c| c.name == text) else {
                                return self.mismatch(n, "constant constructor has another type");
                            };
                            Some(i as u32)
                        }
                        _ => return self.mismatch(n, "constant constructor has another type"),
                    };
                    (d, case, Some(ty))
                } else {
                    let (d, case) =
                        match self
                            .p
                            .select_constructor(from, name, module, args.len(), tests)
                        {
                            Ok(found) => found,
                            Err(message) => {
                                self.p.refusals.push(refusal(
                                    "LANG-7",
                                    self.p.site(self.at, n),
                                    message,
                                ));
                                return None;
                            }
                        };
                    let ty = self.p.decls[d.index()]
                        .generics
                        .is_empty()
                        .then(|| self.p.types.mk(TyKind::Adt(d, vec![])));
                    (d, case, ty)
                }
            }
            Target::Missing => return None,
            _ => return self.fail(n, "a constant expression cannot call a function"),
        };
        let decl = &self.p.decls[d.index()];
        if !self.p.representation_visible(self.at, decl) {
            self.p.refusals.push(refusal(
                "PROG-2",
                self.p.site(self.at, n),
                decl.representation_refusal(),
            ));
            return None;
        }
        let (fields, labelled) = match (&decl.body, case) {
            (DeclBody::Record(fs), None) => (fs.clone(), true),
            (DeclBody::Variant(cs), Some(c)) => {
                (cs[c as usize].fields.clone(), cs[c as usize].labelled)
            }
            _ => return self.fail(n, "a constant constructor needs a record or variant"),
        };
        let event_limits = self.p.event_limits_module(self.at, d);
        if fields.len() != args.len() {
            return self.fail(n, "constant constructor argument count differs");
        }
        // LANG-12: without an expected type, the payloads fix the type arguments in
        // order; each payload whose field type is already closed is checked against it.
        let mut type_args: Vec<Option<TyId>> = match ty.map(|ty| self.p.types.kind(ty)) {
            Some(TyKind::Adt(_, xs)) => xs.iter().copied().map(Some).collect(),
            _ => vec![None; decl.generics.len()],
        };
        let value = self.fields(UNIT, fields.len(), case);
        for (i, (&arg, field)) in args.iter().zip(&fields).enumerate() {
            let node = item.tree.node(arg);
            let child = if labelled {
                if node.kind != NodeKind::LabelledArgument
                    || item.tree.token_text(item.text, node.token?) != field.name
                {
                    let written = if node.kind == NodeKind::LabelledArgument {
                        format!("{}:", item.tree.token_text(item.text, node.token?))
                    } else {
                        "positional".to_owned()
                    };
                    self.p.refusals.push(
                        refusal(
                            "LANG-9",
                            self.p.site(self.at, arg),
                            "constant fields are labelled in declaration order",
                        )
                        .with_comparison(written, format!("{}:", field.name)),
                    );
                    return None;
                }
                item.tree.children(arg)[0]
            } else {
                if node.kind == NodeKind::LabelledArgument {
                    let written = format!("{}:", item.tree.token_text(item.text, node.token?));
                    self.p.refusals.push(
                        refusal(
                            "LANG-9",
                            self.p.site(self.at, arg),
                            "constant payload is positional",
                        )
                        .with_comparison(written, "positional"),
                    );
                    return None;
                }
                arg
            };
            let hint = closed(&self.p.types, field.ty, &type_args).then(|| {
                let args: Vec<TyId> = type_args.iter().map(|x| x.unwrap_or(ERROR)).collect();
                subst(&mut self.p.types, field.ty, &args)
            });
            let value_at_field = self.expr(child, hint, active)?;
            if active
                && let Some(module) = event_limits
                && let Some(problem) =
                    self.p
                        .event_limit_refusal(module, self.at, child, &field.name, value_at_field)
            {
                self.p.refusals.push(problem);
                return None;
            }
            if hint.is_none() && !bind(&self.p.types, field.ty, value_at_field.ty, &mut type_args) {
                return self.mismatch(arg, "constant payload has another type");
            }
            self.set_field(value, i, value_at_field);
        }
        if let Some(message) = open::open_constructor(self.p, d, &type_args, case) {
            self.p
                .refusals
                .push(refusal("LANG-12", self.p.site(self.at, n), message));
            return None;
        }
        let args: Vec<TyId> = type_args.iter().map(|x| x.unwrap_or(ERROR)).collect();
        let ty = ty.unwrap_or_else(|| self.p.types.mk(TyKind::Adt(d, args)));
        if self.p.kind(ty) != Kind::Plain {
            return self.fail(n, "a constant constructor must be plain");
        }
        if matches!(target, Target::ContextualConstructor { .. })
            && let Some(types) = &mut self.constructor_types
        {
            types.insert(self.p.decls[d.index()].path.clone());
        }
        Some(ConstValue { ty, ..value })
    }
}
