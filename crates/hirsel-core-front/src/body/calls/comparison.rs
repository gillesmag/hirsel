//! Failure-only evidence. Probes instantiate the same matcher with () so they
//! neither retain a failed trial nor construct paths on eventual success.
use super::*;
use hirsel_core_resolve::comparison::{
    CallEvidence, ComparisonSite, Component, Constraint, Difference, Operand,
};

const MAX_PATH: usize = 64;
const MAX_VISITS: usize = 256;
const MAX_CALLS: usize = 8;

#[derive(Clone, Copy)]
pub(in crate::body) enum Reason {
    Type,
    Repeated(u32),
    Mode(Mode, Mode),
    Arity,
    Effect,
    Kind,
}

pub(in crate::body) trait Reject: Sized {
    fn reject(found: TyId, expected: TyId, reason: Reason) -> Self;
    fn under(self, step: impl FnOnce() -> Component) -> Self;
}

impl Reject for () {
    fn reject(_: TyId, _: TyId, _: Reason) {}
    fn under(self, _: impl FnOnce() -> Component) {}
}

pub(in crate::body) struct Failure {
    found: TyId,
    expected: TyId,
    reason: Reason,
    // Built from the leaf outwards, reversed once at the refusal.
    path: Vec<Component>,
    visits: usize,
    partial: bool,
}

impl Reject for Box<Failure> {
    #[cold]
    fn reject(found: TyId, expected: TyId, reason: Reason) -> Self {
        Box::new(Failure {
            found,
            expected,
            reason,
            path: Vec::new(),
            visits: 0,
            partial: false,
        })
    }
    #[cold]
    fn under(mut self, step: impl FnOnce() -> Component) -> Self {
        if self.path.len() < MAX_PATH {
            self.path.push(step());
        } else {
            self.partial = true;
        }
        self
    }
}

impl Failure {
    pub(in crate::body) fn repeated(&self) -> bool {
        matches!(self.reason, Reason::Repeated(_))
    }
    fn visit(&mut self) -> bool {
        if self.visits == MAX_VISITS {
            self.partial = true;
            return false;
        }
        self.visits += 1;
        true
    }
}

/// A checked argument's direct function reference. A descriptor wrapper
/// contributes a type argument to the path, but no parameter of its own.
struct Callback<'a> {
    function: &'a FnDecl,
    wrapped: bool,
}

impl Callback<'_> {
    fn site(&self, path: &[Component]) -> ComparisonSite {
        ComparisonSite::Header(self.function.path.clone(), path.to_vec())
    }
    fn name(&self) -> &str {
        &self.function.path.0.name
    }
}

impl Cx<'_, '_, '_> {
    pub(in crate::body) fn unify(&mut self, pt: TyId, at: TyId, s: &mut [Option<TyId>]) -> bool {
        self.unify_rooted(pt, at, s, &[])
    }
    pub(super) fn unify_rooted(
        &mut self,
        pt: TyId,
        at: TyId,
        s: &mut [Option<TyId>],
        roots: &[Option<TyId>],
    ) -> bool {
        self.match_argument::<()>(pt, at, s, roots).is_ok()
    }

    pub(in crate::body) fn match_argument<E: comparison::Reject>(
        &mut self,
        pt: TyId,
        at: TyId,
        s: &mut [Option<TyId>],
        roots: &[Option<TyId>],
    ) -> Result<(), E> {
        // Never constrains nothing at the top level, but is a type inside a pattern.
        if at == NEVER || (pt == at && roots.is_empty() && !has_param(&self.t, pt)) {
            return Ok(());
        }
        let mut comparisons = 0;
        let result = self.unify_part(pt, at, s, roots, &mut comparisons);
        self.out.counts.types += comparisons;
        result
    }

    #[cold]
    pub(super) fn refuse_call_bound(
        &mut self,
        f: usize,
        slot: u32,
        t: TyId,
        n: NodeId,
        missing: u16,
    ) {
        let (a, b) = (self.shown(t), crate::decls::bound_names(missing));
        let path = &self.p.fns[f].path;
        let module = match path.0.modules.as_slice() {
            [module] if path.package_is("core", "1") => module.as_str(),
            _ => "",
        };
        let transfer = crate::decls::SEND | crate::decls::CROSS;
        let unit = path.0.name.starts_with("spawn_unit");
        let rule = match module {
            "task" if unit && missing & transfer != 0 => "CONC-15",
            "task" | "channel" | "conn" if missing & transfer != 0 => "CONC-2",
            _ => "LANG-12",
        };
        let message = format!("`{a}` is not {b}");
        let mut row = refusal(rule, self.cause(n), message).with_comparison(a, b);
        if let Some((call, Some(g), _)) = self.context()
            && g.path == *path
        {
            let ordinal = self
                .kids(call)
                .iter()
                .skip(1)
                .position(|&a| a == n)
                .map(|i| i as u32);
            self.basic_evidence(&mut row, Difference::Bound, ordinal);
            if let Some(e) = &mut row.comparison {
                e.generic = Some(slot);
            }
        }
        self.push_refusal(row);
    }
    fn callback(&self, mut arg: NodeId) -> Option<Callback<'_>> {
        for _ in 0..MAX_CALLS {
            if self.kind(arg) != NodeKind::Group {
                break;
            }
            arg = self.kids(arg)[0];
        }
        let wrapped = self.kind(arg) == NodeKind::Call;
        if wrapped {
            let &[head, item] = self.kids(arg) else {
                return None;
            };
            if self.p.fn_flags(self.named_callee(head)?) & crate::FN_CORE_CODE_DESCRIBE == 0 {
                return None;
            }
            arg = item;
        }
        let function = &self.p.fns[self.named_callee(arg)?];
        Some(Callback { function, wrapped })
    }

    /// The fixed-type path uses equality on nested components. At the outer
    /// callable LANG-13 compares parameters, result, directional marks, kind.
    #[cold]
    pub(in crate::body) fn fixed_failure(&self, found: TyId, expected: TyId) -> Box<Failure> {
        let mut failure = Box::<Failure>::reject(found, expected, Reason::Type);
        loop {
            let (a, b) = (failure.found, failure.expected);
            if !failure.visit() {
                break;
            }
            let mut first = |xs: &[TyId], ys: &[TyId]| {
                for (i, (&x, &y)) in xs.iter().zip(ys).enumerate() {
                    if !failure.visit() {
                        return None;
                    }
                    if x != y {
                        return Some((i, x, y));
                    }
                }
                None
            };
            let (step, x, y) = match (self.t.kind(a), self.t.kind(b)) {
                (TyKind::Adt(d, xs), TyKind::Adt(e, ys)) if d == e => {
                    let Some((i, x, y)) = first(xs, ys) else {
                        break;
                    };
                    (
                        Component::Argument(self.p.decls[d.index()].path.0.name.clone(), i as u32),
                        x,
                        y,
                    )
                }
                (TyKind::Tuple(xs), TyKind::Tuple(ys)) if xs.len() == ys.len() => {
                    let Some((i, x, y)) = first(xs, ys) else {
                        break;
                    };
                    (Component::TupleField(i as u32), x, y)
                }
                (TyKind::Array(x, n), TyKind::Array(y, m)) if n == m => {
                    (Component::ArrayElement, *x, *y)
                }
                (TyKind::View(x), TyKind::View(y)) => (Component::View, *x, *y),
                (TyKind::Anchored(x, r), TyKind::Anchored(y, s)) => {
                    if x != y {
                        (Component::Anchored, *x, *y)
                    } else {
                        (Component::Anchor, *r, *s)
                    }
                }
                (TyKind::Fn(xs, xr, xw, xk), TyKind::Fn(ys, yr, yw, yk)) => {
                    if xs.len() != ys.len() {
                        failure.reason = Reason::Arity;
                        break;
                    }
                    let mut parameter = None;
                    for (i, (&(xm, x), &(ym, y))) in xs.iter().zip(ys).enumerate() {
                        if !failure.visit() {
                            break;
                        }
                        if xm != ym {
                            failure.reason = Reason::Mode(xm, ym);
                            if failure.path.len() < MAX_PATH {
                                failure.path.push(Component::Parameter(i as u32));
                            } else {
                                failure.partial = true;
                            }
                            break;
                        }
                        if x != y {
                            parameter = Some((Component::Parameter(i as u32), x, y));
                            break;
                        }
                    }
                    if failure.partial || matches!(failure.reason, Reason::Mode(..)) {
                        break;
                    }
                    if let Some(parameter) = parameter {
                        parameter
                    } else if xr != yr {
                        (Component::Result, *xr, *yr)
                    } else {
                        if !xw.fits(*yw) || (!failure.path.is_empty() && xw != yw) {
                            failure.reason = Reason::Effect;
                        } else if xk != yk {
                            failure.reason = Reason::Kind;
                        }
                        break;
                    }
                }
                _ => break,
            };
            if failure.path.len() == MAX_PATH {
                failure.partial = true;
                break;
            }
            failure.path.push(step);
            failure.found = x;
            failure.expected = y;
        }
        failure.path.reverse();
        failure
    }

    fn formal_component(&self, ty: TyId, step: &Component) -> Option<TyId> {
        Some(match (self.t.kind(ty), step) {
            (TyKind::Adt(_, xs), Component::Argument(_, i))
            | (TyKind::Tuple(xs), Component::TupleField(i)) => *xs.get(*i as usize)?,
            (TyKind::Fn(xs, ..), Component::Parameter(i)) => xs.get(*i as usize)?.1,
            (TyKind::Fn(_, r, ..), Component::Result) => *r,
            (TyKind::Anchored(x, _), Component::Anchored)
            | (TyKind::View(x), Component::View)
            | (TyKind::Array(x, _), Component::ArrayElement)
            | (TyKind::Anchored(_, x), Component::Anchor) => *x,
            _ => return None,
        })
    }

    /// Search only occurrences of this callee's formal, paired with a known
    /// operand. Equality of the concrete type alone never establishes a link.
    fn occurrence(
        &self,
        failure: &mut Failure,
        generic: u32,
        formal: TyId,
        actual: TyId,
        path: &mut Vec<Component>,
    ) -> bool {
        if !failure.visit() {
            return false;
        }
        if let TyKind::Param(i) = self.t.kind(formal) {
            return *i == generic && actual == failure.expected;
        }
        if !has_param(&self.t, formal) {
            return false;
        }
        if path.len() == MAX_PATH {
            failure.partial = true;
            return false;
        }
        let mut descend = |failure: &mut Failure, step, x, y| {
            path.push(step);
            if self.occurrence(failure, generic, x, y, path) {
                return true;
            }
            path.pop();
            false
        };
        match (self.t.kind(formal), self.t.kind(actual)) {
            (TyKind::Fn(xs, xr, ..), TyKind::Fn(ys, yr, ..)) if xs.len() == ys.len() => {
                for (i, (&(_, x), &(_, y))) in xs.iter().zip(ys).enumerate().take(MAX_VISITS) {
                    if failure.partial {
                        return false;
                    }
                    if descend(failure, Component::Parameter(i as u32), x, y) {
                        return true;
                    }
                }
                if xs.len() > MAX_VISITS {
                    failure.partial = true;
                    return false;
                }
                descend(failure, Component::Result, *xr, *yr)
            }
            (TyKind::Adt(d, xs), TyKind::Adt(e, ys)) if d == e => {
                for (i, (&x, &y)) in xs.iter().zip(ys).enumerate().take(MAX_VISITS) {
                    if failure.partial {
                        return false;
                    }
                    if descend(
                        failure,
                        Component::Argument(self.p.decls[d.index()].path.0.name.clone(), i as u32),
                        x,
                        y,
                    ) {
                        return true;
                    }
                }
                if xs.len() > MAX_VISITS {
                    failure.partial = true;
                }
                false
            }
            (TyKind::Tuple(xs), TyKind::Tuple(ys)) if xs.len() == ys.len() => {
                for (i, (&x, &y)) in xs.iter().zip(ys).enumerate().take(MAX_VISITS) {
                    if failure.partial {
                        return false;
                    }
                    if descend(failure, Component::TupleField(i as u32), x, y) {
                        return true;
                    }
                }
                if xs.len() > MAX_VISITS {
                    failure.partial = true;
                }
                false
            }
            (TyKind::Array(x, n), TyKind::Array(y, m)) if n == m => {
                descend(failure, Component::ArrayElement, *x, *y)
            }
            (TyKind::View(x), TyKind::View(y)) => descend(failure, Component::View, *x, *y),
            (TyKind::Anchored(x, _), TyKind::Anchored(y, _)) => {
                descend(failure, Component::Anchored, *x, *y)
            }
            _ => false,
        }
    }

    fn leaf_values(&self, failure: &Failure) -> (Difference, String, String) {
        let (a, b) = (failure.found, failure.expected);
        if let Reason::Mode(x, y) = failure.reason {
            return (
                Difference::ParameterMode,
                x.keyword().into(),
                y.keyword().into(),
            );
        }
        if let (TyKind::Fn(xs, _, xw, xk), TyKind::Fn(ys, _, yw, yk)) =
            (self.t.kind(a), self.t.kind(b))
        {
            match failure.reason {
                Reason::Arity => {
                    return (
                        Difference::Arity,
                        xs.len().to_string(),
                        ys.len().to_string(),
                    );
                }
                Reason::Kind => {
                    return (
                        Difference::CallableKind,
                        format!("{xk:?}"),
                        format!("{yk:?}"),
                    );
                }
                Reason::Effect => {
                    let marks = |m: &Marks| {
                        if *m == Marks::NONE {
                            "non-waiting"
                        } else {
                            m.words().trim()
                        }
                    };
                    return (Difference::Effect, marks(xw).into(), marks(yw).into());
                }
                _ => {}
            }
        }
        (Difference::Type, self.shown(a), self.shown(b))
    }

    fn context(&self) -> Option<(NodeId, Option<&FnDecl>, Option<Want>)> {
        match self.diagnostic_callee? {
            DiagnosticCallee::Named(f, n, want) => Some((n, Some(&self.p.fns[f]), want)),
            DiagnosticCallee::Value(_, n) => Some((n, None, None)),
        }
    }

    #[cold]
    pub(in crate::body) fn basic_evidence(
        &self,
        row: &mut Refusal,
        kind: Difference,
        ordinal: Option<u32>,
    ) {
        let Some((n, g, _)) = self.context() else {
            return;
        };
        let Some((provided, expected)) = row.declared.as_ref().zip(row.required.as_ref()) else {
            return;
        };
        let formal = g
            .zip(ordinal)
            .and_then(|(g, i)| g.params.get(i as usize))
            .map(|p| self.p.index.symbols.text(p.name).to_owned());
        row.comparison = Some(Box::new(CallEvidence {
            kind,
            definition: g.map(|g| g.path.clone()),
            call: self.span(n),
            ordinal,
            formal,
            producer: None,
            provided: Operand {
                value: provided.clone(),
                path: vec![],
                site: Some(ComparisonSite::Local(row.primary.span)),
                label: format!("provided {provided}"),
            },
            expected: Operand {
                value: expected.clone(),
                path: vec![],
                site: g.map(|g| ComparisonSite::Header(g.path.clone(), vec![])),
                label: format!("requires {expected}"),
            },
            origin: Constraint::DeclaredParameter,
            generic: None,
            other: None,
            depth: 0,
            partial: false,
        }));
    }

    /// Only a direct operand which was constrained through its result
    /// participates. A closure body, independent sibling or explicit pin
    /// cannot carry a demand through this edge.
    #[cold]
    pub(super) fn explain_nested_results(
        &mut self,
        before: usize,
        n: NodeId,
        g: &FnDecl,
        args: &[NodeId],
        want: Option<Want>,
        explicit: bool,
    ) {
        for k in before..self.out.refusals.len() {
            let Some(c) = self.out.refusals[k].comparison.as_deref() else {
                continue;
            };
            if c.partial
                || c.origin != Constraint::ExpectedResult
                || c.call == self.span(n)
                || c.generic.is_none()
            {
                continue;
            }
            let Some((i, p)) = args
                .iter()
                .zip(&g.params)
                .enumerate()
                .find_map(|(i, (&a, p))| {
                    (self.kind(a) == NodeKind::Call && self.span(a) == c.call).then_some((i, p))
                })
            else {
                continue;
            };
            let through = matches!(self.t.kind(p.ty), TyKind::Param(_))
                && p.ty == g.result
                && !explicit
                && want.is_some_and(|w| w.payload == 0 && !has_hole(&self.t, w.ty));
            if has_param(&self.t, p.ty) && !through {
                continue;
            }
            let call = self.span(n);
            let name = self.p.index.symbols.text(p.name).to_owned();
            let c = self.out.refusals[k].comparison.as_deref_mut().unwrap();
            if usize::from(c.depth) >= MAX_CALLS {
                c.partial = true;
                continue;
            }
            c.depth += 1;
            if c.producer.is_none() {
                c.producer = c.definition.take();
            }
            c.definition = Some(g.path.clone());
            c.call = call;
            c.ordinal = Some(i as u32);
            c.formal = Some(name.clone());
            if let TyKind::Param(slot) = self.t.kind(p.ty) {
                c.generic = Some(*slot);
            } else {
                c.generic = None;
                c.origin = Constraint::DeclaredParameter;
                let mut path = vec![Component::Parameter(i as u32)];
                path.extend(c.expected.path.iter().cloned());
                c.expected.site = Some(ComparisonSite::Header(g.path.clone(), path));
                c.expected.label = format!("{} requires {} for {name}", g.path, c.expected.value);
            }
        }
    }

    #[cold]
    pub(in crate::body) fn explain_fit(
        &self,
        row: &mut Refusal,
        arg: NodeId,
        mut failure: Box<Failure>,
    ) {
        let Some((n, g, want)) = self.context() else {
            return;
        };
        let Some((&head, args)) = self.kids(n).split_first() else {
            return;
        };
        let index = args.iter().position(|&a| a == arg);
        // A refusal inside a nested expression is not an argument refusal.
        if index.is_none() && arg != n {
            return;
        }
        failure.path.reverse();
        let ordinal = index.map(|i| i as u32);
        let param = g.zip(index).and_then(|(g, i)| g.params.get(i));
        let formal = param.map(|p| self.p.index.symbols.text(p.name).to_owned());
        let callback = index.and_then(|_| self.callback(arg));
        let producer = (self.kind(arg) == NodeKind::Call)
            .then(|| self.named_callee(self.kids(arg)[0]))
            .flatten()
            .map(|f| self.p.fns[f].path.clone());
        let mut path = failure.path.clone();
        let mut generic = None;
        if !failure.partial
            && let Some(p) = param
        {
            let mut ty = Some(p.ty);
            for step in &path {
                if !failure.visit() {
                    ty = None;
                    break;
                }
                ty = ty.and_then(|t| self.formal_component(t, step));
            }
            if let Some(t) = ty
                && let TyKind::Param(i) = self.t.kind(t)
                && matches!(failure.reason, Reason::Type | Reason::Repeated(_))
                && ![failure.found, failure.expected].iter().any(|&v| {
                    has_param(&self.t, v) || has_hole(&self.t, v) || mentions_error(&self.t, v)
                })
                && (!failure.repeated() || matches!(failure.reason,Reason::Repeated(j) if j==*i))
            {
                generic = Some(*i);
            }
        }
        let (kind, provided, expected) = self.leaf_values(&failure);
        if kind == Difference::Effect && path.len() < MAX_PATH {
            path.push(Component::Effect);
        }
        let mut declared_path = ordinal
            .map(Component::Parameter)
            .into_iter()
            .collect::<Vec<_>>();
        declared_path.extend(path.iter().cloned());
        if callback.is_some() && matches!(path.first(),Some(Component::Argument(_,0)))
            && param.is_some_and(|p|matches!(self.t.kind(p.ty),TyKind::Adt(d,_) if self.p.decls[d.index()].role==Some(Role::StaticFn))) {
            path.remove(0);
        }
        let name = callback
            .as_ref()
            .map(|cb| cb.name().to_owned())
            .or_else(|| formal.clone())
            .unwrap_or_else(|| ordinal.map_or("result".into(), |i| format!("argument {}", i + 1)));
        let given_site = if failure.partial {
            None
        } else if let Some(cb) = &callback {
            Some(cb.site(&path))
        } else if let Some(producer) = &producer {
            let mut result = vec![Component::Result];
            result.extend(path.iter().cloned());
            Some(ComparisonSite::Header(producer.clone(), result))
        } else {
            Some(ComparisonSite::Local(self.span(arg)))
        };
        let mut evidence = CallEvidence {
            kind,
            definition: g.map(|g| g.path.clone()),
            call: self.span(n),
            ordinal,
            formal,
            producer,
            provided: Operand {
                value: provided.clone(),
                path: path.clone(),
                site: given_site,
                label: format!("{name} uses {provided}"),
            },
            expected: Operand {
                value: expected.clone(),
                path: path.clone(),
                site: g
                    .filter(|_| index.is_some() && !failure.partial)
                    .map(|g| ComparisonSite::Header(g.path.clone(), declared_path)),
                label: format!("requires {expected}"),
            },
            origin: if index.is_some() {
                Constraint::DeclaredParameter
            } else {
                Constraint::ExpectedResult
            },
            generic,
            other: None,
            depth: 0,
            partial: failure.partial,
        };
        if let (Some(g), Some(i), Some(slot)) = (g, index, generic) {
            let (_, types) = self.item.tree.callee_parts(head);
            let pin = g
                .generics
                .iter()
                .enumerate()
                .filter(|(_, p)| !p.region)
                .zip(types)
                .find(|((j, _), _)| *j == slot as usize);
            let mut other_path = Vec::new();
            if let Some((_, &node)) = pin {
                evidence.origin = Constraint::ExplicitTypeArgument;
                evidence.expected.site = Some(ComparisonSite::Local(self.span(node)));
                evidence.expected.path.clear();
                evidence.expected.label = format!("explicit type argument {expected}");
            } else if let Some(w) = want
                && let Some(result) = self.expected_part(g.result, w)
                && self.occurrence(&mut failure, slot, result, w.ty, &mut other_path)
            {
                evidence.origin = Constraint::ExpectedResult;
                evidence.expected.path = other_path;
                evidence.expected.site = Some(ComparisonSite::Local(self.span(n)));
                evidence.expected.label = format!("the result requires {expected}");
            } else {
                evidence.origin = Constraint::Unknown;
                // The same formal must occur at both positions of this exact
                // call. No assumption about which sibling inference visited first.
                for (j, (&a, p)) in args.iter().zip(&g.params).enumerate() {
                    if failure.partial || !failure.visit() {
                        break;
                    }
                    if !has_param(&self.t, p.ty) {
                        continue;
                    }
                    let Some(cb) = self.callback(a) else { continue };
                    if !cb.function.generics.is_empty() {
                        continue;
                    }
                    let mut pattern = p.ty;
                    if let TyKind::Adt(d, xs) = self.t.kind(pattern)
                        && self.p.decls[d.index()].role == Some(Role::StaticFn)
                    {
                        pattern = xs[0];
                    } else if cb.wrapped {
                        continue;
                    }
                    let mut other_path = Vec::new();
                    if !self.occurrence(
                        &mut failure,
                        slot,
                        pattern,
                        cb.function.callable,
                        &mut other_path,
                    ) || (j == i && other_path == path)
                    {
                        continue;
                    }
                    evidence.kind = Difference::RepeatedParameter;
                    evidence.origin = if j == i {
                        Constraint::WithinArgument
                    } else {
                        Constraint::Argument
                    };
                    evidence.other = Some(j as u32);
                    evidence.expected.site = Some(cb.site(&other_path));
                    evidence.expected.path = other_path;
                    evidence.expected.label = format!("{} uses {expected}", cb.name());
                    let variable = self.p.index.symbols.text(g.generics[slot as usize].name);
                    row.message = if j == i {
                        format!("{name} uses both {expected} and {provided} for {variable}")
                    } else {
                        format!("{} and {name} disagree on {variable}", cb.name())
                    };
                    break;
                }
                if evidence.other.is_none() && failure.repeated() {
                    evidence.kind = Difference::RepeatedParameter;
                }
            }
        }
        if let Some(cb) = &callback {
            let name = cb.name();
            match kind {
                Difference::ParameterMode => {
                    if let Some(Component::Parameter(i)) = path.last() {
                        row.message = format!("{name} needs {expected} on parameter {}", i + 1);
                        evidence.provided.label =
                            format!("{name} declares parameter {} as {provided}", i + 1);
                    }
                }
                Difference::Effect => {
                    if let (TyKind::Fn(_, _, x, _), TyKind::Fn(_, _, y, _)) =
                        (self.t.kind(failure.found), self.t.kind(failure.expected))
                    {
                        if x.waits && !y.waits {
                            row.message = format!("{name} can wait");
                        } else if !x.noalloc && y.noalloc {
                            row.message = format!("{name} must promise noalloc");
                        }
                    }
                }
                Difference::Arity => {
                    row.message = format!("{name} has {provided} parameters, expected {expected}")
                }
                _ => {}
            }
        }
        evidence.partial |= failure.partial;
        row.comparison = Some(Box::new(evidence));
    }
}
