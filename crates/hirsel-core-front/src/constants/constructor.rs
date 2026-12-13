use super::*;
use crate::constructor_fields::{Operand, PlanError, plan};
use hirsel_core_resolve::{CausalRole, Cause};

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
        if !labelled && fields.len() != args.len() {
            return self.fail(n, "constant constructor argument count differs");
        }
        let operands: Vec<Operand<'_>> = args
            .iter()
            .map(|&arg| {
                let node = item.tree.node(arg);
                match node.token {
                    Some(t) if node.kind == NodeKind::LabelledArgument => Operand::Labelled(
                        item.tree.token_text(item.text, t),
                        item.tree.children(arg)[0],
                    ),
                    _ => Operand::Other,
                }
            })
            .collect();
        let plan = match plan::<true>(&fields, labelled, args, &operands) {
            Ok(plan) => plan,
            Err(e) => {
                let site = match e.at() {
                    Some(arg) => self.p.site(self.at, arg),
                    None => {
                        let end = item.tree.node(n).origin.span.end;
                        let close = hirsel_core_syntax::Span {
                            start: end.saturating_sub(1),
                            end,
                        };
                        self.p.site_span(self.at, close)
                    }
                };
                let mut r = refusal("LANG-9", site, e.message());
                if let PlanError::Duplicate { first, .. } = e {
                    r.causal.push(Cause {
                        site: self.p.site(self.at, first),
                        role: CausalRole::ConflictsHere,
                    });
                } else if let Some((written, required)) = e.comparison() {
                    r = r.with_comparison(written, required);
                }
                self.p.refusals.push(r);
                return None;
            }
        };
        let mut type_args: Vec<Option<TyId>> = match ty.map(|ty| self.p.types.kind(ty)) {
            Some(TyKind::Adt(_, xs)) => xs.iter().copied().map(Some).collect(),
            _ => vec![None; decl.generics.len()],
        };
        let value = self.fields(UNIT, fields.len(), case);
        for supplied in plan {
            let (i, arg, child) = (supplied.field, supplied.arg, supplied.operand);
            let field = &fields[i];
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
        if self.p.kind(ty) != Kind::Plain && !self.p.static_string_aggregate(ty) {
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
