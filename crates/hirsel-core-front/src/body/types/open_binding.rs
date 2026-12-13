use super::*;

const SCRUTINEE_ASCRIPTION: &str = "Ascribe the scrutinee as `(expr : T)`.";

fn mentions_parameter(types: &impl TyRead, ty: TyId, index: u32) -> bool {
    if !has_param(types, ty) {
        return false;
    }
    match types.kind(ty) {
        TyKind::Param(i) => *i == index,
        TyKind::Adt(_, fields) | TyKind::Tuple(fields) => fields
            .iter()
            .any(|&ty| mentions_parameter(types, ty, index)),
        TyKind::Array(ty, _) | TyKind::Anchored(ty, _) | TyKind::View(ty) => {
            mentions_parameter(types, *ty, index)
        }
        TyKind::Fn(params, result, _, _) => {
            mentions_parameter(types, *result, index)
                || params
                    .iter()
                    .any(|&(_, ty)| mentions_parameter(types, ty, index))
        }
        _ => false,
    }
}

pub(in crate::body) struct OpenResult {
    node: NodeId,
    ty: TyId,
    refusal: usize,
    parameters: Vec<(String, u16)>,
    cause: String,
    numeric: Vec<Scalar>,
}

impl Cx<'_, '_, '_> {
    pub(in crate::body) fn refuse_open_constructor(
        &mut self,
        n: NodeId,
        decl: &crate::decls::TypeDecl,
        result: TyId,
        found: &[Option<TyId>],
    ) {
        let open: Vec<_> = decl
            .generics
            .iter()
            .zip(found)
            .enumerate()
            .filter(|(_, (_, found))| found.is_none())
            .map(|(i, (g, _))| (i, g))
            .collect();
        let names = open
            .iter()
            .map(|(_, g)| format!("`{}`", self.p.index.symbols.text(g.name)))
            .collect::<Vec<_>>()
            .join(", ");
        let message = if self.patterns.scrutinee_value == Some(n) {
            format!(
                "{} of `{}` is still open: nothing here fixes it. {SCRUTINEE_ASCRIPTION}",
                names, decl.path.0.name
            )
        } else {
            format!(
                "{} of `{}` is still open: nothing here fixes it; write the type on the `let`, \
                 or ascribe the value",
                names, decl.path.0.name
            )
        };
        let refusal = refusal("LANG-12", self.cause(n), message);
        self.refuse_open_result(
            n,
            refusal,
            decl.path.0.name.clone(),
            result,
            found,
            &open,
            Vec::new(),
        );
    }

    pub(in crate::body) fn refuse_open_type_parameters(
        &mut self,
        call: NodeId,
        function: &FnDecl,
        found: &[Option<TyId>],
        open: &[usize],
    ) {
        let named: Vec<_> = open.iter().map(|&i| (i, &function.generics[i])).collect();
        let names = named
            .iter()
            .map(|(_, g)| format!("`{}`", self.p.index.symbols.text(g.name)))
            .collect::<Vec<_>>()
            .join(", ");
        let children = self.kids(call);
        let callee = match self.kind(call) {
            NodeKind::Try => children[1],
            _ => children[0],
        };
        let callee = crate::decls::path_text(self.item, callee);
        let mut message = format!("cannot infer type parameter {names} of `{callee}`.");
        let mut numeric = self.numeric_result_types(function, found, open);
        let suffix_at = (!numeric.is_empty())
            .then(|| self.left_number_of(call))
            .flatten()
            .and_then(|(literal, negative)| {
                let text = self.token_text(literal);
                let fitting: Vec<_> = numeric
                    .iter()
                    .copied()
                    .filter(|&ty| match self.token_kind(literal) {
                        Some(TokenKind::Integer) => {
                            let Some((signed, width)) = Ty::Scalar(ty).int() else {
                                return false;
                            };
                            let limit = if signed {
                                (1u128 << (width - 1)) - u128::from(!negative)
                            } else if negative {
                                return false;
                            } else {
                                (1u128 << width) - 1
                            };
                            int_magnitude(text).is_some_and(|n| n <= limit)
                        }
                        Some(TokenKind::Float) => parse_float_bits(ty, text, negative).is_some(),
                        _ => false,
                    })
                    .collect();
                if fitting.is_empty() {
                    return None;
                }
                numeric = fitting;
                Some(self.cause(literal).span.end)
            });
        let in_result = open
            .iter()
            .any(|&i| mentions_parameter(&self.t, function.result, i as u32));
        if suffix_at.is_some() {
            message.push_str(" Suffix the left operand's literal with a type that fits the call.");
        } else if in_result {
            let result = self.partial(function.result, found);
            let scrutinee = self.patterns.scrutinee_value == Some(call);
            if result != HOLE {
                let shape = self.shown(result);
                message.push_str(&format!(
                    " Give the call a result type with shape `{shape}`, filling in the missing types."
                ));
            } else if !scrutinee {
                message.push_str(" Give the call a result type in a binding or an ascription.");
            }
            if scrutinee {
                message.push(' ');
                message.push_str(SCRUTINEE_ASCRIPTION);
            } else if result != HOLE {
                message.push_str(
                    " Ascribe the expression as `(expr : Type)` or bind it with a written type.",
                );
            }
        } else if function.params.iter().any(|param| {
            open.iter()
                .any(|&i| mentions_parameter(&self.t, param.ty, i as u32))
        }) {
            message.push_str(" Supply a typed argument that constrains the parameter.");
        } else {
            let list = function
                .generics
                .iter()
                .filter(|g| !g.region)
                .map(|_| "Type")
                .collect::<Vec<_>>()
                .join(", ");
            message.push_str(&format!(" This parameter appears in neither the argument types nor the result type. Select the instance with `{callee}::[{list}](…)`."));
        }
        let mut refusal = refusal("LANG-12", self.cause(call), message);
        if suffix_at.is_some() {
            refusal.detail = Some(Box::new(RefusalDetail::OpenNumericResult {
                types: numeric.into_iter().map(|ty| ty.name().to_owned()).collect(),
                suffix_at,
            }));
            self.push_refusal(refusal);
        } else if in_result && self.kind(call) != NodeKind::Try {
            self.refuse_open_result(
                call,
                refusal,
                callee,
                function.result,
                found,
                &named,
                numeric,
            );
        } else {
            self.push_refusal(refusal);
        }
    }

    fn numeric_result_types(
        &self,
        function: &FnDecl,
        found: &[Option<TyId>],
        open: &[usize],
    ) -> Vec<Scalar> {
        let [i] = open else { return Vec::new() };
        if !matches!(self.t.kind(function.result), TyKind::Param(p) if *p as usize == *i) {
            return Vec::new();
        }
        let Some(op) = numeric_glue::NumericOp::named(&function.path) else {
            return Vec::new();
        };
        let args = function.params.iter().map(|p| {
            let ty = match self.t.kind(p.ty) {
                TyKind::Param(i) => found[*i as usize]?,
                _ => p.ty,
            };
            scalar_kind(ty)
        });
        let Some(args) = args.collect::<Option<Vec<_>>>() else {
            return Vec::new();
        };
        Scalar::ALL
            .into_iter()
            .filter(|&s| op.accepts(&args, Some(s), &[]))
            .collect()
    }

    fn left_number_of(&self, call: NodeId) -> Option<(NodeId, bool)> {
        let tree = self.item.tree;
        let nodes = self.item.range.nodes.clone();
        let start = nodes.start;
        let mut parent = vec![u32::MAX; (nodes.end - start) as usize];
        for id in nodes {
            let n = NodeId(id);
            for &child in tree.children(n) {
                if let Some(p) = parent.get_mut(child.0.wrapping_sub(start) as usize) {
                    *p = id;
                }
            }
        }
        let up = |n: NodeId| {
            parent
                .get(n.0.wrapping_sub(start) as usize)
                .filter(|&&p| p != u32::MAX)
                .map(|&p| NodeId(p))
        };
        let mut at = call;
        let mut p = up(at)?;
        while self.kind(p) == NodeKind::Group {
            at = p;
            p = up(at)?;
        }
        if self.kind(p) != NodeKind::Binary
            || !matches!(
                self.token_text(p),
                "+" | "-"
                    | "*"
                    | "/"
                    | "%"
                    | "&"
                    | "|"
                    | "^"
                    | "<"
                    | "<="
                    | ">"
                    | ">="
                    | "=="
                    | "!="
            )
        {
            return None;
        }
        let [left, right] = self.kids(p) else {
            return None;
        };
        if *right != at {
            return None;
        }
        let mut literal = *left;
        while self.kind(literal) == NodeKind::Group {
            literal = self.kids(literal)[0];
        }
        let negative = self.kind(literal) == NodeKind::Unary && self.token_text(literal) == "-";
        if negative {
            literal = self.kids(literal)[0];
        }
        let literal = self.bare_number(literal)?;
        self.unsuffixed_number(literal)
            .then_some((literal, negative))
    }

    #[allow(clippy::too_many_arguments)]
    fn refuse_open_result(
        &mut self,
        node: NodeId,
        r: Refusal,
        cause: String,
        result: TyId,
        found: &[Option<TyId>],
        open: &[(usize, &crate::decls::Generic)],
        numeric: Vec<Scalar>,
    ) {
        let refusal = self.out.refusals.len();
        self.push_refusal(r);
        if self.out.refusals.len() == refusal || self.discovery.active.is_some() {
            return;
        }
        let start = self.fd.generics.len();
        let mut args: Vec<_> = found.iter().map(|t| t.unwrap_or(HOLE)).collect();
        for (i, (formal, _)) in open.iter().enumerate() {
            args[*formal] = self.t.mk(TyKind::Param((start + i) as u32));
        }
        let ty = subst(&mut self.t, result, &args);
        if !self.diagnostic_type_fits(ty) {
            return;
        }
        self.open_result = Some(Box::new(OpenResult {
            node,
            ty,
            refusal,
            parameters: open
                .iter()
                .map(|(_, g)| (format!("`{}`", self.p.index.symbols.text(g.name)), g.bounds))
                .collect(),
            cause,
            numeric,
        }));
    }

    #[cold]
    pub(in crate::body) fn carry_open_call(
        &mut self,
        node: NodeId,
        f: &FnDecl,
        args: &[NodeId],
        found: &[Option<TyId>],
    ) {
        if self.kind(node) == NodeKind::Call {
            self.carry_open_result(
                node,
                f.result,
                found,
                args.iter().copied().zip(f.params.iter().map(|p| p.ty)),
            );
        }
    }

    pub(in crate::body) fn carry_open_result(
        &mut self,
        node: NodeId,
        result: TyId,
        found: &[Option<TyId>],
        operands: impl IntoIterator<Item = (NodeId, TyId)>,
    ) {
        let Some(mut open) = self.open_result.take() else {
            return;
        };
        if let Some((_, param)) = operands
            .into_iter()
            .find(|&(arg, _)| self.open_operand(arg) == open.node)
        {
            let mut args = found.to_vec();
            if self.unify(param, open.ty, &mut args) {
                let args: Vec<_> = args.into_iter().map(|ty| ty.unwrap_or(HOLE)).collect();
                open.ty = subst(&mut self.t, result, &args);
                if !self.diagnostic_type_fits(open.ty) {
                    return;
                }
                open.node = node;
            }
        }
        self.open_result = Some(open);
    }

    #[cold]
    pub(in crate::body) fn carry_open_try(&mut self, node: NodeId, operand: NodeId) {
        if let Some(mut open) = self.open_result.take() {
            if open.node == self.open_operand(operand)
                && let Some((_, success, _)) = self.result_parts(open.ty)
            {
                open.node = node;
                open.ty = success;
            }
            self.open_result = Some(open);
        }
    }

    #[cold]
    pub(in crate::body) fn diagnose_open_binding(&mut self, pat: NodeId, value: NodeId) {
        let Some(open) = self.open_result.take() else {
            return;
        };
        if self.open_operand(value) != open.node {
            return;
        }
        let start = self.fd.generics.len();
        let names = open
            .parameters
            .iter()
            .enumerate()
            .filter(|(i, _)| mentions_parameter(&self.t, open.ty, (start + i) as u32))
            .map(|(_, (name, _))| name.as_str())
            .collect::<Vec<_>>();
        if names.is_empty() {
            return;
        }
        let position = self.cause(pat);
        let name = self.token_text(pat);
        let mut message = format!(
            "cannot infer type parameter {} of `{}` for `{name}`.",
            names.join(", "),
            open.cause
        );
        let hint = self.binding_type_hint(pat).filter(|&ty| {
            let mut args: Vec<_> = (0..start)
                .map(|i| Some(self.t.mk(generic_arg(&self.fd, i))))
                .collect();
            args.resize(start + open.parameters.len(), None);
            self.diagnostic_type_fits(ty)
                && self.unify(open.ty, ty, &mut args)
                && args[start..]
                    .iter()
                    .zip(&open.parameters)
                    .all(|(ty, (_, bounds))| {
                        ty.is_some_and(|ty| {
                            crate::decls::missing_bounds(
                                &self.p.decls,
                                &self.t,
                                ty,
                                &self.params,
                                *bounds,
                            ) == 0
                        })
                    })
                && (open.numeric.is_empty()
                    || args[start]
                        .and_then(scalar_kind)
                        .is_some_and(|ty| open.numeric.contains(&ty)))
        });
        let hint = hint.or_else(|| {
            if open.parameters.len() != 1
                || !matches!(self.t.kind(open.ty), TyKind::Param(i) if *i as usize == start)
            {
                return None;
            }
            [Scalar::U64, Scalar::I64, Scalar::F64]
                .into_iter()
                .find(|ty| open.numeric.contains(ty))
                .or_else(|| open.numeric.first().copied())
                .map(scalar)
        });
        let annotation = hint.and_then(|ty| self.binding_type_text(ty, false));
        let detail = if let Some(ty) = annotation {
            message.push_str(&format!(" Write `{name}: {ty}` on the `let`."));
            Some(Box::new(RefusalDetail::BindingType(ty)))
        } else {
            message.push_str(" Write the type on the `let`");
            if let Some(shape) = self.binding_type_text(open.ty, true)
                && shape != "…"
            {
                message.push_str(&format!(" with shape `{shape}`"));
            }
            message.push('.');
            None
        };
        let r = &mut self.out.refusals[open.refusal];
        r.primary = position;
        r.message = message;
        r.detail = detail;
    }

    fn diagnostic_type_fits(&self, ty: TyId) -> bool {
        use crate::type_limits::{TYPE_DEPTH, TYPE_NODES, structural_extent};
        structural_extent(&self.t, &mut HashMap::default(), ty, 1)
            .is_ok_and(|extent| extent.nodes <= TYPE_NODES && extent.depth <= TYPE_DEPTH)
    }

    fn open_operand(&self, mut n: NodeId) -> NodeId {
        while matches!(
            self.kind(n),
            NodeKind::Group | NodeKind::BytesArgument | NodeKind::StepsArgument
        ) || self.kind(n) == NodeKind::Unary && self.token_text(n) == "take"
        {
            n = self.kids(n)[0];
        }
        n
    }

    fn binding_type_hint(&mut self, pat: NodeId) -> Option<TyId> {
        let binder = self.binder(pat)?;
        let tail = *self.kids(self.fd.body?).last()?;
        let mut value = self.open_operand(*self.kids(tail).first()?);
        if !matches!(
            self.kind(tail),
            NodeKind::ExpressionStatement | NodeKind::Discard
        ) {
            return None;
        }
        let is_binding = |cx: &Self, n| matches!(cx.p.target(cx.at, cx.open_operand(n)), Some(Target::Binder(b)) if *b == binder);
        let mut want = Want::new(self.fd.result);
        if self.kind(value) == NodeKind::Return {
            value = self.open_operand(*self.kids(value).first()?);
        } else if self.kind(tail) == NodeKind::Discard {
            want.ty = UNIT;
        }
        while self.kind(value) == NodeKind::Try {
            value = self.open_operand(self.kids(value)[0]);
            want.payload += 1;
        }
        if is_binding(self, value) && want.payload == 0 {
            return Some(want.ty);
        }
        if self.kind(value) != NodeKind::Call {
            return None;
        }
        let (&head, args) = self.kids(value).split_first()?;
        let Some(f) = self.named_callee(head) else {
            let [arg] = args else { return None };
            if !is_binding(self, *arg) || want.payload != 0 {
                return None;
            }
            let Target::ContextualConstructor { name, module } = *self.p.target(self.at, head)?
            else {
                return None;
            };
            let TyKind::Adt(d, types) = self.t.kind(want.ty) else {
                return None;
            };
            let decl = &self.p.decls[d.index()];
            if module.is_some_and(|m| m != decl.site.module) {
                return None;
            }
            let DeclBody::Variant(cases) = &decl.body else {
                return None;
            };
            let case = cases
                .iter()
                .find(|c| !c.labelled && c.name == self.p.index.symbols.text(name))?;
            let [field] = case.fields.as_slice() else {
                return None;
            };
            let types = types.clone();
            return Some(subst(&mut self.t, field.ty, &types));
        };
        let f = &self.p.fns[f];
        let mut params = f
            .params
            .iter()
            .zip(args)
            .filter(|(_, arg)| is_binding(self, **arg));
        let param = params.next()?.0;
        if params.next().is_some() {
            return None;
        }
        let mut found = vec![None; f.generics.len()];
        let result = self.expected_part(f.result, want)?;
        if !self.unify(result, want.ty, &mut found) {
            return None;
        }
        let args: Vec<_> = found.iter().map(|ty| ty.unwrap_or(HOLE)).collect();
        Some(subst(&mut self.t, param.ty, &args))
    }

    fn binding_type_text(&self, ty: TyId, partial: bool) -> Option<String> {
        let list = |args: &[TyId]| {
            Some(
                args.iter()
                    .map(|&ty| self.binding_type_text(ty, partial))
                    .collect::<Option<Vec<_>>>()?
                    .join(", "),
            )
        };
        Some(match self.t.kind(ty) {
            TyKind::Hole if partial => "…".into(),
            TyKind::Param(i) => match self.fd.generics.get(*i as usize) {
                Some(g) => self.p.index.symbols.text(g.name).to_owned(),
                None if partial => "…".into(),
                None => return None,
            },
            TyKind::Adt(d, args)
                if args.as_slice() == [scalar(Scalar::U8)]
                    && self.p.decls[d.index()].role == Some(Role::List)
                    && self.p.index.symbols.find("Bytes").is_some_and(|name| {
                        !self.fd.generics.iter().any(|g| g.name == name)
                            && self
                                .p
                                .index
                                .member(
                                    self.fd.site.module,
                                    name,
                                    hirsel_core_resolve::Namespace::Type,
                                    false,
                                )
                                .is_none()
                    }) =>
            {
                "Bytes".into()
            }
            TyKind::Adt(d, args) => {
                let path = &self.p.decls[d.index()].path.0;
                let index = &self.p.index;
                let from = self.fd.site.module;
                let name = index.symbols.find(&path.name)?;
                let member = |module| {
                    index.members_named(
                        from,
                        module,
                        name,
                        hirsel_core_resolve::Namespace::Type,
                        false,
                    )
                };
                let matches_decl = |id: hirsel_core_resolve::DefinitionId| matches!(self.p.by_definition[id.0 as usize], Some(Def::Type(found)) if found == *d);
                let shadowed = self.fd.generics.iter().any(|g| g.name == name);
                let local = member(from)
                    .next()
                    .or_else(|| index.prelude(name, hirsel_core_resolve::Namespace::Type, false));
                let mut text = if !shadowed && local.is_some_and(matches_decl) {
                    path.name.clone()
                } else {
                    let qualified = self.p.qualified_type_name(from, *d);
                    let (qualifier, _) = qualified.rsplit_once('.')?;
                    let module = index.qualified_module(from, qualifier.split('.'))?;
                    if !member(module).any(matches_decl) {
                        return None;
                    }
                    qualified
                };
                if !args.is_empty() {
                    text.push_str(&format!("[{}]", list(args)?));
                }
                text
            }
            TyKind::Tuple(args) => {
                let comma = if args.len() == 1 { "," } else { "" };
                format!("({}{comma})", list(args)?)
            }
            TyKind::Array(ty, size) => {
                format!("Inline[{}, {size}]", self.binding_type_text(*ty, partial)?)
            }
            TyKind::View(ty) => format!("View[{}]", self.binding_type_text(*ty, partial)?),
            TyKind::Scalar(_) | TyKind::Vector(_) | TyKind::Unit | TyKind::Never => self.shown(ty),
            _ => return None,
        })
    }
}
