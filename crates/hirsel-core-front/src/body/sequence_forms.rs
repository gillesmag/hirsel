//! SEM-9 bracket literals and diagnostics for sequence types.
use super::*;

const INLINE_SPELLING: &str = "an `Inline` is written `[a, b]` or `[x; n]`";
pub(super) const DETERMINED_TWICE: &str = "a type parameter is determined twice differently";

impl<'c, 'a> Cx<'c, 'a, '_> {
    /// `message`, followed by the expected form's spelling when `found` is one of
    /// the two forms and `expected` is the other.
    pub(super) fn spelled(&self, message: String, found: TyId, expected: TyId) -> String {
        if matches!(self.t.kind(self.bare(expected)), TyKind::Array(..))
            && self.list_literal_item(self.bare(found)).is_some()
        {
            format!("{message}: {INLINE_SPELLING}")
        } else if let Some(sibling) = self.suffixed_sibling(found) {
            format!(
                "{message}; available: `{sibling}` takes `{}`",
                self.shown(found)
            )
        } else {
            message
        }
    }

    /// LANG-7's available note for a call into a type-suffixed family: the function
    /// beside the callee whose name is the callee's with `_` and the found scalar type
    /// (`float.min_f32` beside `float.min`), when it takes that type.
    fn suffixed_sibling(&self, found: TyId) -> Option<String> {
        let Some(calls::DiagnosticCallee::Named(f)) = self.diagnostic_callee else {
            return None;
        };
        if !matches!(self.t.kind(found), TyKind::Scalar(_)) {
            return None;
        }
        let path = &self.p.fns[f].path.0;
        let name = format!("{}_{}", path.name, self.shown(found));
        let sibling = self.p.fns.iter().find(|g| {
            let other = &g.path.0;
            other.name == name
                && (&other.package, &other.modules) == (&path.package, &path.modules)
                && g.params.iter().any(|parameter| parameter.ty == found)
        })?;
        let index = self.p.index;
        let from = self.p.modules[self.at.module as usize].id;
        if sibling.site.module == from {
            return Some(name);
        }
        // An extension of a core module is read through the core module's name.
        let extends = match &path.modules[..] {
            [module] => index
                .symbols
                .find(module)
                .is_some_and(|module| index.core_module(module).is_some()),
            _ => false,
        };
        let head = (!extends)
            .then(|| index.package_head(from, sibling.site.module))
            .flatten();
        let spelling = head
            .into_iter()
            .chain(path.modules.iter().map(String::as_str))
            .chain(std::iter::once(name.as_str()))
            .collect::<Vec<_>>()
            .join(".");
        Some(spelling)
    }

    /// LANG-11 for an argument that determines a type parameter differently from an
    /// earlier argument: the argument's type against the parameter type as the earlier
    /// arguments determined it.
    /// LANG-11 for an argument that does not unify with its parameter type `pt`. Where
    /// the argument differs from what the parameter itself writes, apart from its type
    /// parameters, no parameter was determined twice: the argument has the wrong type,
    /// and the refusal names both types and a variant of the expected type that wraps
    /// the found one.
    pub(super) fn refuse_argument(
        &mut self,
        e: NodeId,
        pt: TyId,
        found: TyId,
        before: TyId,
        message: &str,
    ) {
        if !self.written_mismatch(pt, found) {
            return self.refuse_twice(e, found, before, message);
        }
        let (a, b) = (self.shown(before), self.shown(found));
        let mut message = format!("expected `{a}`, found `{b}`");
        if let Some(variant) = self.wrapping_variant(before, found) {
            message.push_str(&format!("; available: `{variant}(..)` makes one from it"));
        }
        self.refuse_compared("LANG-11", e, b, a, message);
    }

    /// Whether `at` differs from parameter type `pt` at a part `pt` writes, rather than
    /// at a type parameter.
    fn written_mismatch(&self, pt: TyId, at: TyId) -> bool {
        match (self.t.kind(pt), self.t.kind(at)) {
            (TyKind::Param(_) | TyKind::Region(_) | TyKind::Hole | TyKind::Error, _)
            | (_, TyKind::Error | TyKind::Hole | TyKind::Never) => false,
            (TyKind::Adt(d, a), TyKind::Adt(e, b)) if d == e && a.len() == b.len() => {
                a.iter().zip(b).any(|(&x, &y)| self.written_mismatch(x, y))
            }
            (TyKind::Tuple(a), TyKind::Tuple(b)) if a.len() == b.len() => {
                a.iter().zip(b).any(|(&x, &y)| self.written_mismatch(x, y))
            }
            (TyKind::View(a), TyKind::View(b)) => self.written_mismatch(*a, *b),
            (TyKind::Array(a, n), TyKind::Array(b, m)) if n == m => self.written_mismatch(*a, *b),
            (
                TyKind::Adt(..) | TyKind::Tuple(_) | TyKind::Array(..) | TyKind::Scalar(_),
                TyKind::Adt(..) | TyKind::Tuple(_) | TyKind::Array(..) | TyKind::Scalar(_),
            ) => true,
            _ => false,
        }
    }

    /// The one variant of `expected`'s type whose single payload has `found`'s type
    /// head, when the reader may construct it.
    fn wrapping_variant(&self, expected: TyId, found: TyId) -> Option<&str> {
        let TyKind::Adt(d, _) = self.t.kind(self.bare(expected)) else {
            return None;
        };
        let TyKind::Adt(f, _) = self.t.kind(self.bare(found)) else {
            return None;
        };
        let decl = &self.p.decls[d.index()];
        let DeclBody::Variant(cases) = &decl.body else {
            return None;
        };
        if decl.opaque {
            return None;
        }
        let mut fitting = cases.iter().filter(|case| match case.fields.as_slice() {
            [field] => matches!(self.t.kind(self.bare(field.ty)), TyKind::Adt(g, _) if g == f),
            _ => false,
        });
        match (fitting.next(), fitting.next()) {
            (Some(case), None) => Some(case.name.as_str()),
            _ => None,
        }
    }

    /// LANG-13 for a callable of type `found` that does not fit the written callable
    /// type `expected`: both signatures, and the first part that differs.
    pub(super) fn refuse_callable_fit(&mut self, n: NodeId, found: TyId, expected: TyId) {
        let (a, b) = (self.shown(expected), self.shown(found));
        let mut message = format!("expected `{a}`, found `{b}`");
        if let Some(difference) = self.callable_difference(found, expected) {
            message.push_str(&format!("; {difference}"));
        }
        let mut row = refusal("LANG-13", self.cause(n), message).with_comparison(b, a);
        if let Some(annotations) = self.closure_parameter_repairs(n, found, expected) {
            row = row.with_detail(RefusalDetail::ClosureParameterTypes { annotations });
        }
        self.push_refusal(row);
    }

    fn closure_parameter_repairs(
        &self,
        mut n: NodeId,
        found: TyId,
        expected: TyId,
    ) -> Option<Vec<(Span, String)>> {
        while self.kind(n) == NodeKind::Group {
            n = self.kids(n)[0];
        }
        if !matches!(self.kind(n), NodeKind::Closure | NodeKind::ScopedClosure) {
            return None;
        }
        let (
            TyKind::Fn(found, result, found_marks, found_kind),
            TyKind::Fn(expected, want_result, want_marks, want_kind),
        ) = (self.t.kind(found), self.t.kind(expected))
        else {
            return None;
        };
        if found.len() != expected.len()
            || result != want_result
            || !found_marks.fits(*want_marks)
            || found_kind != want_kind
        {
            return None;
        }
        let params = self.kids(self.kids(n)[0]);
        let mut annotations = Vec::new();
        for ((&(old_mode, old), &(new_mode, new)), &parameter) in
            found.iter().zip(expected).zip(params)
        {
            if old_mode != new_mode {
                return None;
            }
            if old != new {
                let TyKind::Scalar(scalar) = self.t.kind(new) else {
                    return None;
                };
                let span = self.span(*self.kids(parameter).first()?);
                annotations.push((span, scalar.name().to_owned()));
            }
        }
        (!annotations.is_empty()).then_some(annotations)
    }

    /// The first part of callable type `found` that keeps it from fitting `expected`,
    /// in the order LANG-13 compares them: a parameter by position, the result, the
    /// marks, then the kind.
    fn callable_difference(&self, found: TyId, expected: TyId) -> Option<String> {
        let (TyKind::Fn(a, ar, aw, _), TyKind::Fn(b, br, bw, _)) =
            (self.t.kind(found), self.t.kind(expected))
        else {
            return None;
        };
        Some(if a.len() != b.len() {
            "the parameter count differs".to_owned()
        } else if let Some(i) = a.iter().zip(b).position(|(x, y)| x != y) {
            format!("parameter {} differs", i + 1)
        } else if ar != br {
            "the result differs".to_owned()
        } else if !aw.fits(*bw) {
            "the marks differ".to_owned()
        } else {
            "the kind differs".to_owned()
        })
    }

    pub(super) fn refuse_twice(&mut self, e: NodeId, found: TyId, before: TyId, message: &str) {
        let message = self.spelled(message.to_owned(), found, before);
        let (found, before) = (self.shown(found), self.shown(before));
        // The two instantiations are the cause; without them the message names
        // a parameter the reader never wrote.
        let message = format!("{message}: this is `{found}`, determined before as `{before}`");
        self.refuse_compared("LANG-11", e, found, before, message);
    }

    pub(super) fn list_literal_item(&self, ty: TyId) -> Option<TyId> {
        match self.t.kind(ty) {
            TyKind::Adt(d, args) if self.p.decls[d.index()].role == Some(Role::List) => {
                Some(args[0])
            }
            _ => None,
        }
    }

    pub(super) fn sequence_literal(
        &mut self,
        n: NodeId,
        want: Option<Want>,
    ) -> (TyId, Option<ValueId>) {
        let Some(mut item) = want
            .filter(|w| w.payload == 0)
            .and_then(|w| self.list_literal_item(w.ty))
        else {
            return self.array(n, want);
        };
        let children = self.kids(n);
        let repeat = self.kind(n) == NodeKind::RepeatArray;
        let (elements, count) = if repeat {
            let Some(Num::Int(count)) = self.fold(children[1], Scalar::U64, true) else {
                return (ERROR, None);
            };
            (&children[..1], count as u64)
        } else {
            (children, children.len() as u64)
        };

        // When an open List parameter gets its element type from the literal,
        // determine the type before emitting the reservation or any operand.
        let mut checked_first = false;
        if has_hole(&self.t, item) {
            let Some(&first) = elements.first() else {
                if !self.defer_for_call_context() {
                    self.refuse("LANG-11", n, "an empty list needs an expected element type");
                }
                return (ERROR, None);
            };
            if self.live() {
                let (ty, clean, _) = self.probe(|cx| cx.expr(first, expect(item)).0);
                if !clean || ty == ERROR {
                    self.expr(first, expect(item));
                    return (ERROR, None);
                }
                item = ty;
            } else {
                item = self.expr(first, expect(item)).0;
                checked_first = true;
            }
        }
        if item == ERROR {
            return (ERROR, None);
        }
        if self.type_kind(item) == Kind::Scoped {
            self.refuse("OWN-19", n, "a scoped value is not a collection element");
            return (ERROR, None);
        }
        if repeat && self.type_kind(item) != Kind::Plain {
            self.refuse(
                "SEM-9",
                elements[0],
                "a repeated list element must be plain",
            );
            return (ERROR, None);
        }
        let Some(ty) = self.list_ty(item, n) else {
            return (ERROR, None);
        };
        let length = self.konst(Ty::Scalar(Scalar::U64), count, n);
        // An early return can write to the outer destination while this list
        // still owns its completed prefix.
        let destination = self.destination;
        if destination.is_some() && self.may_return(n) {
            self.destination = None;
        }
        let header = length.and_then(|length| {
            if count == 0 {
                self.list_new(item, ty, n)
            } else {
                self.list_with_capacity(item, length, ty, n)
            }
        });
        self.destination = destination;
        for (i, &child) in elements.iter().enumerate().skip(usize::from(checked_first)) {
            let slot = if repeat {
                None
            } else {
                header.and_then(|header| {
                    let rep = self.rep_at(item, child)?;
                    rep.stored()?;
                    let index = self.konst(Ty::Scalar(Scalar::U64), i as u64, child)?;
                    let ptr = self.list_element(item, header, index, child)?;
                    Some((self.pointer_address(ptr)?, rep))
                })
            };
            let (_, value) = self.expr_into_field(child, expect(item), slot.map(|s| s.0), true);
            if let (Some(header), Some(length), true) = (header, length, self.live()) {
                if repeat {
                    self.list_fill(item, header, length, value, false, child);
                } else {
                    if let Some((at, rep)) = slot {
                        self.install(at, rep, value, child);
                    }
                    // Cleanup can now drop this element if the next one fails.
                    if let (Some(carrier), Some(len)) = (
                        self.list_carrier(item, n),
                        self.konst(Ty::Scalar(Scalar::U64), i as u64 + 1, child),
                    ) {
                        self.set_carrier_word(header, carrier, SeqWord::Len, len, child);
                    }
                }
            }
        }
        (ty, header.filter(|_| self.live()))
    }

    pub(super) fn refuse_detail(
        &mut self,
        rule: &str,
        n: NodeId,
        detail: RefusalDetail,
        message: impl Into<String>,
    ) {
        self.refuse_at_detail(rule, self.span(n), detail, message);
    }

    pub(super) fn refuse_at_detail(
        &mut self,
        rule: &str,
        span: Span,
        detail: RefusalDetail,
        message: impl Into<String>,
    ) {
        self.refuse_from_detail(rule, span, vec![], detail, message);
    }

    pub(super) fn refuse_from_detail(
        &mut self,
        rule: &str,
        span: Span,
        causal: Vec<Cause>,
        detail: RefusalDetail,
        message: impl Into<String>,
    ) {
        let mut r = refusal(rule, self.p.site_span(self.at, span), message).with_detail(detail);
        r.causal = causal;
        self.push_refusal(r);
    }

    pub(super) fn refuse_compared_detail(
        &mut self,
        rule: &str,
        n: NodeId,
        declared: impl Into<String>,
        required: impl Into<String>,
        detail: RefusalDetail,
        message: impl Into<String>,
    ) {
        let site = self.p.site_span(self.at, self.span(n));
        self.push_refusal(
            refusal(rule, site, message)
                .with_comparison(declared, required)
                .with_detail(detail),
        );
    }

    pub(super) fn refuse_missing_capability(&mut self, span: Span, capability: String) {
        let message =
            format!("no `{capability}` argument: authority comes only from a capability argument");
        self.refuse_at_detail(
            "CAP-1",
            span,
            RefusalDetail::MissingCapability { capability },
            message,
        );
    }

    pub(super) fn attach_callee_refusal(&self, r: &mut Refusal) {
        let Some(callee) = self.diagnostic_callee else {
            return;
        };
        let wants_callee = r.callee.is_none()
            && matches!(
                r.rule.as_str(),
                "CAP-1" | "LANG-11" | "LANG-12" | "LANG-13" | "CONC-2" | "CONC-15"
            )
            && matches!(callee, calls::DiagnosticCallee::Named(_));
        if r.rule != "LANG-11" && !wants_callee {
            return;
        }
        let signature = self.shown_callee(callee);
        if r.rule == "LANG-11" {
            r.message.push_str(". Expected signature: ");
            r.message.push_str(&signature);
        }
        if wants_callee && let calls::DiagnosticCallee::Named(index) = callee {
            r.callee = Some(Box::new(hirsel_core_resolve::CalleeRefusal {
                path: self.p.fns[index].path.clone(),
                formal: None,
                signature,
            }));
        }
    }
}
