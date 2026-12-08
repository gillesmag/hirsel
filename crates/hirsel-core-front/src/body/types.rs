use super::*;

const SCRUTINEE_ASCRIPTION: &str = "Ascribe the scrutinee as `(expr : T)`.";

pub(super) fn open_type_parameters<'a>(
    function: &'a FnDecl,
    found: &'a [Option<TyId>],
) -> impl Iterator<Item = usize> + 'a {
    found
        .iter()
        .enumerate()
        .filter_map(|(i, t)| (t.is_none() && !function.generics[i].region).then_some(i))
}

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

impl<'c, 'a> Cx<'c, 'a, '_> {
    pub(super) fn capture_holds(&self, ty: TyId) -> u8 {
        // MEM-17: a clone body runs only for a value whose clone passed this check,
        // so its parameters hold no resource, scoped value or opaque value.
        let cloned = if self.fd.clone_of.is_some() {
            !(crate::H_RESOURCE | crate::H_SCOPED | crate::H_OPAQUE)
        } else {
            !0
        };
        let params = &self.params;
        let mut read = crate::decls::Params(|i: u32| {
            crate::param_holds(params.get(i as usize).copied().unwrap_or(0)) & cloned
        });
        crate::decls::holds_of(&self.p.decls, &self.t, ty, &mut read)
    }

    /// LANG-12: the constructor `n` of `decl` leaves type parameters open.
    pub(super) fn refuse_open_constructor(
        &mut self,
        n: NodeId,
        decl: &crate::decls::TypeDecl,
        found: &[Option<TyId>],
    ) {
        let open: Vec<_> = (decl.generics.iter().zip(found))
            .filter(|(_, found)| found.is_none())
            .map(|(g, _)| format!("`{}`", self.p.index.symbols.text(g.name)))
            .collect();
        let message = if self.patterns.scrutinee_value == Some(n) {
            format!(
                "{} of `{}` is still open: nothing here fixes it. {SCRUTINEE_ASCRIPTION}",
                open.join(", "),
                decl.path.0.name
            )
        } else {
            format!(
                "{} of `{}` is still open: nothing here fixes it; write the type on the `let`, \
                 or ascribe the value",
                open.join(", "),
                decl.path.0.name
            )
        };
        self.refuse("LANG-12", n, message);
    }

    pub(super) fn refuse_open_type_parameters(
        &mut self,
        call: NodeId,
        function: &FnDecl,
        found: &[Option<TyId>],
        open: &[usize],
    ) {
        let names = open
            .iter()
            .map(|&i| format!("`{}`", self.p.index.symbols.text(function.generics[i].name)))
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
        if !numeric.is_empty() {
            refusal.detail = Some(Box::new(RefusalDetail::OpenNumericResult {
                types: numeric.into_iter().map(|ty| ty.name().to_owned()).collect(),
                suffix_at,
            }));
        }
        self.push_refusal(refusal);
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

    /// MEM-29: an element outside core's element module meets the element condition,
    /// with rigid parameters read from their bounds. Refuses at `at` when it does not.
    pub(super) fn element_refused(&mut self, at: NodeId, t: TyId) -> bool {
        let p = self.p;
        if crate::element::exempt(p.index, p.modules[self.at.module as usize].id)
            || !crate::element::refused(&p.decls, &self.t, t, &self.params)
        {
            return false;
        }
        let a = self.shown(t);
        self.refuse_compared(
            "MEM-29",
            at,
            a,
            crate::element::WANTED,
            crate::element::MESSAGE,
        );
        true
    }

    // Grouping does not change the identity of a region argument (MEM-6).
    pub(super) fn binder_path(&self, mut n: NodeId) -> Option<NodeId> {
        while self.kind(n) == NodeKind::Group {
            n = self.kids(n)[0];
        }
        (self.kind(n) == NodeKind::Path
            && matches!(self.p.target(self.at, n), Some(Target::Binder(_))))
        .then_some(n)
    }

    pub(super) fn body_root(&mut self, n: NodeId, region_only: bool) -> TyId {
        let Some(n) = self.binder_path(n) else {
            return ERROR;
        };
        let Some(Target::Binder(b)) = self.p.target(self.at, n).copied() else {
            return ERROR;
        };
        let binder = &self.p.items[self.at.module as usize][self.at.item as usize]
            .resolution
            .binders[b as usize];
        if binder.kind == hirsel_core_resolve::BinderKind::Region
            && let Some(root @ Root::Generic(_)) =
                crate::decls::formal_root(self.item, n, binder.site.span)
        {
            return self.t.mk(TyKind::Region(root));
        }
        let parameter = binder.kind == hirsel_core_resolve::BinderKind::Parameter;
        let header_parameter = self
            .closure_header_params
            .iter()
            .copied()
            .find(|&(slot, ..)| slot == b);
        if let Some((_, depth, index, ty)) = header_parameter {
            if region_only && !self.region_handle(ty) {
                self.refuse("MEM-6", n, "a region argument names a Region value");
                return ERROR;
            }
            return self.t.mk(TyKind::Region(Root::CallableParameter {
                depth: self.callable_type_depth - depth,
                index,
            }));
        }
        let parameter_index = if parameter {
            self.fd.params.iter().position(|p| p.site == binder.site)
        } else {
            None
        };
        let ty = match parameter_index {
            Some(i) => Some(self.fd.params[i].ty),
            None => self.vars[b as usize]
                .map(|v| v.ty)
                .or_else(|| self.captured_root_ty(b)),
        };
        if parameter && parameter_index.is_none() && ty.is_none() {
            // A closure header may name its own parameter before its body context
            // exists. Enclosing formals instead have a resolver slot in the frame.
            self.gap(n, "closure header parameter anchors are not built");
            return ERROR;
        }
        if region_only && binder.kind != hirsel_core_resolve::BinderKind::Region
            && !ty.is_some_and(|ty| matches!(self.t.kind(ty), TyKind::Adt(d, _) if self.p.decls[d.index()].role == Some(Role::Region))) {
            self.refuse("MEM-6", n, "a region argument names a Region value");
            return ERROR;
        }
        if let Some(i) = parameter_index {
            return self.t.mk(TyKind::Region(Root::Parameter(i as u32)));
        }
        // Local and captured roots use resolver identity, like body places. An
        // enclosing formal is never reinterpreted as this closure's parameter.
        self.t.mk(TyKind::Region(Root::Local(b)))
    }

    pub(super) fn outside_vector(&mut self, n: NodeId, ty: TyId, context: &'static str) -> TyId {
        if ty > HOLE && matches!(self.t.kind(ty), TyKind::Vector(_)) {
            self.refuse("SEM-11", n, format!("a vector cannot be {context}"));
            ERROR
        } else {
            ty
        }
    }

    // ---- types written in bodies
    pub(super) fn ty(&mut self, n: NodeId) -> TyId {
        self.ty_result(n, false)
    }
    pub(super) fn ty_result(&mut self, n: NodeId, scoped_roots: bool) -> TyId {
        let ty = self.read_type(n, scoped_roots);
        self.check_type(ty, n)
    }

    fn read_type(&mut self, n: NodeId, scoped_roots: bool) -> TyId {
        self.out.counts.types += 1;
        let c = self.kids(n);
        match self.kind(n) {
            NodeKind::CallableType | NodeKind::OwnCallableType | NodeKind::ScopedCallableType => {
                let callable = match crate::decls::callable_kind(self.item, n) {
                    Ok(k) => k,
                    Err((bound, message)) => {
                        self.refuse("LANG-13", bound, message);
                        return ERROR;
                    }
                };
                self.callable_type_depth += 1;
                let mark = self.closure_header_params.len();
                let result = (|| {
                    let mut params = vec![];
                    let mut result = UNIT;
                    let mut marks = Marks::NONE;
                    for &child in c {
                        match self.kind(child) {
                            NodeKind::Parameters => {
                                for &param in self.kids(child) {
                                    let mode = crate::decls::callable_mode_of(self.kind(param));
                                    let ty_node = self.kids(param)[0];
                                    let ty = self.ty(ty_node);
                                    if mode == Mode::Bytes
                                        && ty != scalar(Scalar::U64)
                                        && ty != ERROR
                                    {
                                        self.refuse(
                                            "LANG-5",
                                            param,
                                            "a `bytes` parameter has type `u64`",
                                        );
                                    }
                                    if let Some(slot) = self.binder(param) {
                                        self.closure_header_params.push((
                                            slot,
                                            self.callable_type_depth,
                                            params.len() as u32,
                                            ty,
                                        ));
                                    }
                                    params.push((mode, ty));
                                }
                            }
                            NodeKind::ResultType => {
                                let node = self.kids(child)[0];
                                result = self.ty_result(node, true);
                                if callable == Callable::ScopedView
                                    && crate::decls::view_result_reserved(
                                        &self.p.decls,
                                        &self.t,
                                        result,
                                    )
                                {
                                    self.refuse(
                                        "LANG-13",
                                        node,
                                        crate::decls::VIEW_RESULT_RESERVED,
                                    );
                                    return ERROR;
                                }
                                if kind(&self.p.decls, &self.t, result, &self.params)
                                    == Kind::Scoped
                                {
                                    let region = |root| {
                                        let Some(Target::Binder(b)) =
                                            self.p.target(self.at, root).copied()
                                        else {
                                            return false;
                                        };
                                        let binder = &self.p.items[self.at.module as usize]
                                            [self.at.item as usize]
                                            .resolution
                                            .binders[b as usize];
                                        binder.kind == hirsel_core_resolve::BinderKind::Region
                                            || self.vars[b as usize]
                                                .map(|v| v.ty)
                                                .or_else(|| self.captured_root_ty(b))
                                                .is_some_and(|ty| self.region_handle(ty))
                                            || self.fd.params.iter().any(|p| {
                                                p.site == binder.site && self.region_handle(p.ty)
                                            })
                                            || self.closure_header_params.iter().any(
                                                |&(slot, _, _, ty)| {
                                                    slot == b && self.region_handle(ty)
                                                },
                                            )
                                    };
                                    if crate::decls::written_result_missing_anchor(
                                        self.p, self.at, node, &region,
                                    ) {
                                        self.refuse(
                                            "OWN-20",
                                            node,
                                            "a callable's scoped result names a region anchor",
                                        );
                                        return ERROR;
                                    }
                                }
                            }
                            NodeKind::Waits => marks.waits = true,
                            NodeKind::Noalloc => marks.noalloc = true,
                            NodeKind::Generics => {
                                self.gap(child, "generic callable types are not built")
                            }
                            _ => {}
                        }
                    }
                    self.t.mk(TyKind::Fn(params, result, marks, callable))
                })();
                self.closure_header_params.truncate(mark);
                self.callable_type_depth -= 1;
                result
            }
            NodeKind::UnitType => UNIT,
            NodeKind::GroupType => self.ty_result(c[0], scoped_roots),
            NodeKind::TupleType => {
                let xs = c
                    .iter()
                    .map(|&x| self.ty_result(x, scoped_roots))
                    .collect::<Vec<_>>();
                if xs.contains(&ERROR) {
                    return ERROR;
                }
                self.t.mk(TyKind::Tuple(xs))
            }
            NodeKind::TypePath => self.named_ty(n, &[]),
            NodeKind::TypeArguments if let Some(id) = self.p.held_send_type(self.at, c) => {
                self.t.mk(TyKind::Adt(id, vec![]))
            }
            NodeKind::TypeArguments
                if matches!(
                    self.p.target(self.at, c[0]),
                    Some(Target::Builtin(hirsel_core_syntax::sym::SIMD))
                ) =>
            {
                if c.len() != 3 {
                    self.refuse(
                        "SEM-11",
                        n,
                        "Simd takes a numeric lane type and a literal lane count",
                    );
                    return ERROR;
                }
                let lane = self.ty_result(c[1], scoped_roots);
                let count = crate::decls::literal_length(self.p.item(self.at), c[2]);
                match crate::decls::vector_shape(&self.t, lane, count) {
                    Ok(shape) => self.t.mk(TyKind::Vector(shape)),
                    Err(message) => {
                        if lane != ERROR {
                            self.refuse("SEM-11", n, message);
                        }
                        ERROR
                    }
                }
            }
            NodeKind::TypeArguments if matches!(self.p.target(self.at, c[0]), Some(Target::Builtin(name)) if self.p.index.symbols.text(*name) == "Inline") =>
            {
                if c.len() != 3 {
                    let message = "Inline takes an element type and a length";
                    self.refuse_type_arguments(n, c.len() - 1, 2, message);
                    return ERROR;
                }
                let element = self.ty_result(c[1], scoped_roots);
                if element == ERROR {
                    return ERROR;
                }
                let count = match self.p.registered_inline_length(self.at, c[2]) {
                    Ok(count) => count,
                    Err(why) => {
                        if let Some((rule, message)) = why {
                            self.refuse(rule, c[2], message);
                        }
                        return ERROR;
                    }
                };
                let element_kind = kind(&self.p.decls, &self.t, element, &self.params);
                if element_kind == Kind::Scoped {
                    let shown = self.shown(element);
                    self.refuse_compared(
                        "OWN-19",
                        c[1],
                        shown,
                        "not scoped",
                        "a scoped value is not a collection element",
                    );
                    return ERROR;
                }
                if !matches!(element_kind, Kind::Plain | Kind::Own) {
                    self.refuse(
                        "SEM-9",
                        c[1],
                        "Inline elements must be plain or own; a type parameter must be plain",
                    );
                    return ERROR;
                }
                self.t.mk(TyKind::Array(element, count))
            }
            NodeKind::TypeArguments => {
                let mut args = vec![];
                for &a in &c[1..] {
                    let ty = self.ty_result(a, scoped_roots);
                    args.push((ty, a));
                }
                if args.iter().any(|&(t, _)| t == ERROR) {
                    return ERROR;
                }
                let mut ty = self.named_ty(c[0], &args);
                if scoped_roots && crate::decls::scoped_payload(&self.p.decls, &self.t, ty) {
                    for &(root, _) in &args {
                        if matches!(self.t.kind(root), TyKind::Region(_)) {
                            ty = self.t.mk(TyKind::Anchored(ty, root));
                        }
                    }
                }
                ty
            }
            NodeKind::Anchor if c.len() == 1 => self.body_root(c[0], true),
            NodeKind::Anchor => {
                let ty = self.ty_result(c[0], scoped_roots);
                let ty = self.outside_vector(c[0], ty, "anchored to a region");
                let root = self.body_root(
                    c[1],
                    !crate::decls::scoped_payload(&self.p.decls, &self.t, ty),
                );
                if !scoped_roots && crate::decls::scoped_payload(&self.p.decls, &self.t, ty) {
                    ty
                } else {
                    self.t.mk(TyKind::Anchored(ty, root))
                }
            }
            _ => {
                self.gap(n, "this type form is not built in bodies");
                ERROR
            }
        }
    }
}

impl<'c, 'a> Cx<'c, 'a, '_> {
    /// A named type written in a body, with its arguments: an alias names its right side
    /// (LANG-9), `View[T]` is the view type, and each argument has the bounds its
    /// parameter declares (LANG-12, OWN-4 for Rc and Arc) and, for a generic other than
    /// Option and Result, is not scoped (OWN-19), as in the declaration pass.
    pub(super) fn named_ty(&mut self, path: NodeId, args: &[(TyId, NodeId)]) -> TyId {
        let p: &'c Program<'a> = self.p;
        let d = match p.target(self.at, path).copied() {
            Some(Target::Builtin(name)) => match Scalar::from_name(p.index.symbols.text(name)) {
                Some(s) if args.is_empty() => return scalar(s),
                Some(_) => {
                    let message = "this type takes no type arguments";
                    self.refuse_type_arguments(path, args.len(), 0, message);
                    return ERROR;
                }
                None if name == hirsel_core_syntax::sym::SIMD => {
                    self.refuse(
                        "SEM-11",
                        path,
                        "Simd takes a numeric lane type and a literal lane count",
                    );
                    return ERROR;
                }
                None => {
                    self.gap(path, "inline array types are not built");
                    return ERROR;
                }
            },
            Some(Target::Definition(q)) if p.is_core_never(q) => {
                if !args.is_empty() {
                    let message = "this type takes no type arguments";
                    self.refuse_type_arguments(path, args.len(), 0, message);
                    return ERROR;
                }
                return NEVER;
            }
            Some(Target::Definition(q)) => match p.by_definition[q.0 as usize].as_ref() {
                Some(Def::Type(d)) => *d,
                _ => {
                    self.refuse(
                        "LANG-7",
                        path,
                        format!("`{}` is not a type", p.index.definition_path(q)),
                    );
                    return ERROR;
                }
            },
            Some(Target::Binder(b)) => {
                let name = &p.items[self.at.module as usize][self.at.item as usize]
                    .resolution
                    .binders[b as usize]
                    .name;
                return match self.fd.generics.iter().position(|g| &g.name == name) {
                    Some(_) if !args.is_empty() => {
                        let message = "a type parameter takes no type arguments";
                        self.refuse_type_arguments(path, args.len(), 0, message);
                        ERROR
                    }
                    Some(i) => self.t.mk(TyKind::Param(i as u32)),
                    None => {
                        self.gap(path, "this type parameter is not built");
                        ERROR
                    }
                };
            }
            _ => {
                self.halt();
                return ERROR;
            }
        };
        let decl = &p.decls[d.index()];
        if args.len() != decl.generics.len() {
            let (name, want) = (&decl.path.0.name, decl.generics.len());
            let message = format!(
                "`{name}` takes {want} type arguments, {} written",
                args.len()
            );
            self.refuse_type_arguments(path, args.len(), want, &message);
            return ERROR;
        }
        if let Some(marker) = crate::foreign::Marker::of(decl)
            && let [(arg, _)] = args
        {
            let module = p.modules[self.at.module as usize].id;
            if *arg != ERROR && !p.foreign_names().admits(p, &self.t, marker, *arg, module) {
                self.refuse(marker.rule(), path, marker.message());
                return ERROR;
            }
        }
        for (g, &(t, at)) in decl.generics.iter().zip(args) {
            if !decl.structural && crate::foreign::holds_raw_handle(&p.decls, &self.t, t) {
                self.refuse("FFI-6", at, "a raw handle cannot be this type argument");
                return ERROR;
            }
            if g.region {
                if !matches!(self.t.kind(t), TyKind::Region(_)) && t != ERROR {
                    self.refuse("MEM-6", at, "a region parameter takes an `in r` argument");
                    return ERROR;
                }
                continue;
            }
            if matches!(self.t.kind(t), TyKind::Region(_)) {
                let message = "a type parameter takes a type, not a region";
                self.refuse_compared("LANG-12", at, "region", "type", message);
                return ERROR;
            }
            if decl.role == Some(Role::Cell) && self.element_refused(at, t) {
                return ERROR;
            }
            if !decl.structural && kind(&p.decls, &self.t, t, &self.params) == Kind::Scoped {
                let a = self.shown(t);
                let message = "a scoped type is not a type argument of a generic other than Option and Result";
                self.refuse_compared("OWN-19", at, a, "not scoped", message);
                return ERROR;
            }
            if matches!(
                decl.role,
                Some(Role::FixedSpan | Role::SeqSpan | Role::IndexedSpan | Role::SeqIndex)
            ) && crate::decls::holds_vector(&p.decls, &self.t, t)
            {
                self.refuse("SEM-11", at, "a vector cannot be an element of region data");
                return ERROR;
            }
            let missing =
                crate::decls::missing_bounds(&p.decls, &self.t, t, &self.params, g.bounds);
            if missing != 0 {
                // LANG-12: a written type argument lacking its parameter's bound
                // (`Rc[HostFile]`) is refused at that argument.
                let rule = if matches!(
                    decl.role,
                    Some(Role::FixedSpan | Role::SeqSpan | Role::IndexedSpan | Role::SeqIndex)
                ) {
                    "MEM-12"
                } else {
                    "LANG-12"
                };
                let (a, b) = (self.shown(t), crate::decls::bound_names(missing));
                let message = format!("type argument is not {b}");
                self.refuse_compared(rule, at, a, b, message);
                return ERROR;
            }
        }
        let tys: Vec<TyId> = args.iter().map(|a| a.0).collect();
        if decl.pack_callable_carrier()
            && !matches!(
                self.t.kind(tys[0]),
                TyKind::Fn(.., Callable::Plain) | TyKind::Param(_) | TyKind::Error
            )
        {
            self.refuse(
                "PACK-14",
                path,
                "a code handle needs a named entry's function type",
            );
            return ERROR;
        }
        if decl.role == Some(Role::View) {
            return self.t.mk(TyKind::View(tys[0]));
        }
        if let DeclBody::Alias(t) = decl.body {
            return subst(&mut self.t, t, &tys);
        }
        self.t.mk(TyKind::Adt(d, tys))
    }
}

pub(super) fn is_type_node(k: NodeKind) -> bool {
    matches!(
        k,
        NodeKind::TypePath
            | NodeKind::TypeArguments
            | NodeKind::UnitType
            | NodeKind::GroupType
            | NodeKind::TupleType
            | NodeKind::CallableType
            | NodeKind::ScopedCallableType
            | NodeKind::OwnCallableType
            | NodeKind::Anchor
    )
}

/// A literal operand's value while it is evaluated (LANG-21).
#[derive(Clone, Copy)]
pub(super) enum Num {
    Int(i128),
    Float(u64),
}
/// `v` cut to `w` bits, read signed or not.
pub(super) fn wrap(v: i128, signed: bool, w: u32) -> i128 {
    let m = v & ((1i128 << w) - 1);
    if signed && m >> (w - 1) != 0 {
        m - (1i128 << w)
    } else {
        m
    }
}
pub(super) fn numeric(s: Scalar) -> bool {
    !matches!(s, Scalar::Bool | Scalar::Char)
}

/// An integer token's digits (with prefix) and its suffix (LANG-3).
pub(crate) fn int_suffix(text: &str) -> (&str, Option<Scalar>) {
    let scalar = match text.as_bytes() {
        [.., b'u', b'8'] => Scalar::U8,
        [.., b'u', b'1', b'6'] => Scalar::U16,
        [.., b'u', b'3', b'2'] => Scalar::U32,
        [.., b'u', b'6', b'4'] => Scalar::U64,
        [.., b'i', b'8'] => Scalar::I8,
        [.., b'i', b'1', b'6'] => Scalar::I16,
        [.., b'i', b'3', b'2'] => Scalar::I32,
        [.., b'i', b'6', b'4'] => Scalar::I64,
        _ => return (text, None),
    };
    (&text[..text.len() - scalar.name().len()], Some(scalar))
}
pub(crate) fn float_suffix(text: &str) -> (&str, Option<Scalar>) {
    for s in [Scalar::F32, Scalar::F64] {
        if let Some(d) = text.strip_suffix(s.name()) {
            return (d, Some(s));
        }
    }
    (text, None)
}
/// The magnitude an integer token's digits spell, or None past u128.
pub(crate) fn int_magnitude(digits: &str) -> Option<u128> {
    let (radix, digits) = match digits.as_bytes() {
        [b'0', b'x', rest @ ..] => (16, rest),
        [b'0', b'o', rest @ ..] => (8, rest),
        [b'0', b'b', rest @ ..] => (2, rest),
        digits => (10, digits),
    };
    // At most 16 hexadecimal digits fit in u64. The byte length bounds the
    // digit count in every radix, including when the input has separators.
    if digits.len() <= 16 {
        magnitude_digits::<false>(radix, digits)
    } else {
        magnitude_digits::<true>(radix, digits)
    }
}

fn magnitude_digits<const CHECK_OVERFLOW: bool>(radix: u128, digits: &[u8]) -> Option<u128> {
    let mut value = 0u128;
    let mut any = false;
    for &byte in digits {
        let digit = match byte {
            b'0'..=b'9' => byte - b'0',
            b'a'..=b'f' => byte - b'a' + 10,
            b'A'..=b'F' => byte - b'A' + 10,
            b'_' => continue,
            _ => return None,
        } as u128;
        if digit >= radix {
            return None;
        }
        value = if CHECK_OVERFLOW {
            value.checked_mul(radix)?.checked_add(digit)?
        } else {
            u128::from(value as u64 * radix as u64 + digit as u64)
        };
        any = true;
    }
    any.then_some(value)
}
/// Parse the digits directly in the type selected by LANG-3 and LANG-21.
pub(crate) fn parse_float_bits(s: Scalar, digits: &str, negative: bool) -> Option<u64> {
    let without_separators;
    let digits = if digits.contains('_') {
        without_separators = digits.replace('_', "");
        &without_separators
    } else {
        digits
    };
    match s {
        Scalar::F32 => {
            let x: f32 = digits.parse().ok()?;
            Some(float32_bits(if negative { -x } else { x }))
        }
        Scalar::F64 => {
            let x: f64 = digits.parse().ok()?;
            Some(float64_bits(if negative { -x } else { x }))
        }
        _ => None,
    }
}

pub(crate) fn float_negate_bits(s: Scalar, bits: u64) -> u64 {
    if s == Scalar::F32 {
        float32_bits(-f32::from_bits(bits as u32))
    } else {
        float64_bits(-f64::from_bits(bits))
    }
}

pub(crate) fn float_binary_bits(s: Scalar, op: &str, a: u64, b: u64) -> u64 {
    if s == Scalar::F32 {
        let (a, b) = (f32::from_bits(a as u32), f32::from_bits(b as u32));
        float32_bits(match op {
            "+" => a + b,
            "-" => a - b,
            "*" => a * b,
            _ => a / b,
        })
    } else {
        let (a, b) = (f64::from_bits(a), f64::from_bits(b));
        float64_bits(match op {
            "+" => a + b,
            "-" => a - b,
            "*" => a * b,
            _ => a / b,
        })
    }
}

// Use the canonical NaN of each width so constants do not depend on the host (SEM-2).
fn float32_bits(x: f32) -> u64 {
    if x.is_nan() {
        0x7fc0_0000
    } else {
        u64::from(x.to_bits())
    }
}

fn float64_bits(x: f64) -> u64 {
    if x.is_nan() {
        0x7ff8_0000_0000_0000
    } else {
        x.to_bits()
    }
}
