//! Find types from sibling arguments when an operand needs context. Each actual
//! argument is checked and emitted in source order.
use super::*;

pub(super) struct ArgumentInference {
    pub(super) found: Vec<Option<TyId>>,
    pub(super) hinted: Vec<bool>,
    pub(super) through: usize,
    pub(super) stalled: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Discovery {
    Unavailable,
    Typed(Option<TyId>),
    Waiting,
}

impl<'c, 'a> Cx<'c, 'a, '_> {
    /// Discovery can retain the known parts of an expression's type.
    pub(in crate::body) fn defer_for_call_context(&mut self) -> bool {
        if let Some(waiting) = &mut self.argument_discovery {
            *waiting = true;
            true
        } else {
            false
        }
    }

    /// Simple operands synthesise directly or are already handled as literal operands.
    pub(super) fn can_wait_for_argument_type(&self, n: NodeId) -> bool {
        match self.kind(n) {
            NodeKind::Group => self.can_wait_for_argument_type(self.kids(n)[0]),
            NodeKind::Literal | NodeKind::Unit | NodeKind::Ascription => false,
            NodeKind::Path => !matches!(self.p.target(self.at, n), Some(Target::Binder(_))),
            NodeKind::Call => self
                .named_callee(self.kids(n)[0])
                .is_none_or(|f| has_param(&self.t, self.p.fns[f].result)),
            _ => true,
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn infer_sibling_arguments(
        &mut self,
        g: &FnDecl,
        args: &[NodeId],
        first: usize,
        expression: NodeId,
        want: Option<Want>,
        found: &[Option<TyId>],
        roots: &[Option<TyId>],
    ) -> Option<ArgumentInference> {
        if !args
            .iter()
            .enumerate()
            .skip(first + 1)
            .any(|(i, &argument)| {
                let e = self.argument_expression(argument);
                !self.defer_call_argument(e)
                    && self.known_rooted(g.params[i].ty, found, roots).is_none()
            })
        {
            return None;
        }
        let mut inferred = found.to_vec();
        let mut hinted = vec![false; args.len()];
        hinted[first] = true;
        match self.discover_argument_type(g, first, expression, want, &mut inferred, roots) {
            Discovery::Unavailable => return None,
            Discovery::Typed(synthesised) => {
                let expected = self.known_rooted(g.params[first].ty, &inferred, roots)?;
                // Feeding a converted type back into an independent expression
                // can change the inference of its inner calls.
                if self.argument_discovery.is_none() && synthesised != Some(expected) {
                    return None;
                }
                return Some(ArgumentInference {
                    found: inferred,
                    hinted,
                    through: first + 1,
                    stalled: false,
                });
            }
            Discovery::Waiting => {}
        }
        let mut pending = vec![(first, expression)];
        for (i, &argument) in args.iter().enumerate().skip(first + 1) {
            let e = self.argument_expression(argument);
            if self.discover_argument_type(g, i, e, want, &mut inferred, roots)
                == Discovery::Waiting
            {
                hinted[i] = true;
                pending.push((i, e));
            }
        }
        // Only a new binding can unblock an operand. Retry the operands that
        // needed context until the call reaches a fixed point.
        let mut previous = found.to_vec();
        while !pending.is_empty() && inferred != previous {
            previous.copy_from_slice(&inferred);
            pending.retain(|&(i, e)| {
                self.discover_argument_type(g, i, e, want, &mut inferred, roots)
                    == Discovery::Waiting
            });
        }
        let stalled = pending.len() == args.len() && inferred == found;
        Some(ArgumentInference {
            found: inferred,
            hinted,
            through: args.len(),
            stalled,
        })
    }

    fn argument_expression(&self, argument: NodeId) -> NodeId {
        match self.kind(argument) {
            NodeKind::StepsArgument | NodeKind::BytesArgument => self.kids(argument)[0],
            _ => argument,
        }
    }

    fn discover_argument_type(
        &mut self,
        g: &FnDecl,
        i: usize,
        e: NodeId,
        want: Option<Want>,
        found: &mut [Option<TyId>],
        roots: &[Option<TyId>],
    ) -> Discovery {
        let pt = g.params[i].ty;
        if self.known_rooted(pt, found, roots).is_some() {
            return Discovery::Unavailable;
        }
        if self.defer_call_argument(e) {
            return Discovery::Waiting;
        }
        let mut trial = found.to_vec();
        let mode = match g.params[i].mode {
            Mode::Steps => Mode::View,
            mode => mode,
        };
        let ((matched, synthesised), clean, waiting) = self.probe(|probe| {
            let mut value = None;
            if probe.argument_rooted(mode, pt, 0, i, e, &mut trial, &mut value, roots) {
                (true, None)
            } else {
                let (ty, _) = probe.open_argument(e, g, i, want, &trial, roots);
                let operand = probe.inference_operand_type(g, i, ty);
                (probe.unify_rooted(pt, operand, &mut trial, roots), Some(ty))
            }
        });
        let checked = matched && clean;
        if checked {
            found.copy_from_slice(&trial);
        }
        match (checked, waiting) {
            (true, true) => Discovery::Waiting,
            (true, false) => Discovery::Typed(synthesised),
            _ => Discovery::Unavailable,
        }
    }

    /// Type with `check` in a scratch checker, in discovery. It shares this
    /// checker's type arena so its types remain valid; its ownership changes,
    /// diagnostics and any IR stay private. Also returns whether it refused
    /// nothing, and whether an expression kept a type open for its context.
    pub(in crate::body) fn probe<R>(
        &mut self,
        check: impl FnOnce(&mut Cx<'c, 'a, '_>) -> R,
    ) -> (R, bool, bool) {
        let mut emitter = Emitter::new();
        let mut probe = Cx::new(self.p, self.definition, &mut emitter);
        std::mem::swap(&mut self.t, &mut probe.t);
        probe.fd = self.fd.clone();
        probe.header = self.header;
        probe.params.clone_from(&self.params);
        probe.vars.clone_from(&self.vars);
        for var in probe.vars.iter_mut().flatten() {
            var.binding = match var.binding {
                Binding::Value(_) => Binding::Value(None),
                Binding::Slot(_) => Binding::Slot(None),
            };
            var.holds = 0;
            var.own = None;
        }
        probe.anchors = self.anchors.clone();
        probe.steps.clone_from(&self.steps);
        probe.capture_frame = self
            .capture_frame
            .as_ref()
            .map(|frame| frame.for_inference());
        probe.enclosing_frame = self.enclosing_frame;
        probe.scope_slots.clone_from(&self.scope_slots);
        probe.depth = self.depth;
        probe.born = self.born;
        probe.frame_level = self.frame_level;
        probe.patterns.guard = self.patterns.guard;
        probe.entry = self.entry;
        probe.versioned = self.versioned;
        probe.argument_discovery = Some(false);
        for frame in &self.frames {
            probe.push_frame(frame.label.clone(), frame.kind, frame.hint);
            probe.frames.last_mut().unwrap().ty = frame.ty;
        }
        let result = check(&mut probe);
        let clean = probe.out.refusals.is_empty()
            && probe.out.gaps.is_empty()
            && probe.out.resource_refusal.is_none();
        probe.out.counts.bytes = 0;
        self.out.counts += probe.out.counts;
        std::mem::swap(&mut self.t, &mut probe.t);
        (result, clean, probe.argument_discovery == Some(true))
    }

    /// Defer literal operands and aggregates made entirely of unsuffixed numbers
    /// until their parameter type is known (LANG-11).
    pub(super) fn defer_call_argument(&mut self, n: NodeId) -> bool {
        match self.kind(n) {
            NodeKind::Tuple | NodeKind::Array | NodeKind::RepeatArray => {
                self.literal_call_aggregate(n)
            }
            NodeKind::Group => self.defer_call_argument(self.kids(n)[0]),
            _ => !self.synthesises(n),
        }
    }

    fn literal_call_aggregate(&self, n: NodeId) -> bool {
        match self.kind(n) {
            NodeKind::Literal => self.unsuffixed_number(n),
            NodeKind::RepeatArray => self.literal_call_aggregate(self.kids(n)[0]),
            NodeKind::Tuple | NodeKind::Array | NodeKind::Group => self
                .kids(n)
                .iter()
                .all(|&child| self.literal_call_aggregate(child)),
            _ => false,
        }
    }

    pub(super) fn open_argument(
        &mut self,
        e: NodeId,
        g: &FnDecl,
        i: usize,
        want: Option<Want>,
        found: &[Option<TyId>],
        roots: &[Option<TyId>],
    ) -> (TyId, Option<ValueId>) {
        let pt = g.params[i].ty;
        if let Some(hint) = want.and_then(|w| self.payload_argument(g.result, pt, w)) {
            self.expr_hinted(e, Some(hint))
        } else if self.structured_argument(e, pt)
            || matches!(self.kind(e), NodeKind::Closure | NodeKind::ScopedClosure)
            || self.kind(e) == NodeKind::Path
                && matches!(self.p.target(self.at, e), Some(Target::Definition(id))
                    if matches!(self.p.by_definition[id.0 as usize], Some(Def::Fn(_))))
        {
            let ty = self.partial_rooted(pt, found, roots);
            self.expr_hinted(e, expect(ty))
        } else if self.kind(e) == NodeKind::Call {
            self.out.counts.nodes += 1;
            let ty = self.partial_rooted(pt, found, roots);
            self.call(e, expect(ty))
        } else {
            self.expr(e, None)
        }
    }

    pub(super) fn inference_operand_type(&self, g: &FnDecl, i: usize, ty: TyId) -> TyId {
        match self.t.kind(ty) {
            TyKind::View(inner)
                if g.params[i].mode == Mode::View
                    && !matches!(self.t.kind(g.params[i].ty), TyKind::View(_)) =>
            {
                *inner
            }
            _ => ty,
        }
    }

    /// Substitute the call's known arguments before using its callable type.
    /// A caller's own type parameter is a type, while an unset argument is a hole.
    pub(in crate::body) fn infer_closure_params(
        &mut self,
        closure: NodeId,
        params: &[NodeId],
        expected: Option<TyId>,
    ) -> Result<Option<TyId>, ()> {
        let Some(&first) = params.iter().find(|&&param| self.kids(param).is_empty()) else {
            return Ok(None);
        };
        if params.iter().any(|&param| !self.kids(param).is_empty()) {
            self.refuse(
                "LANG-11",
                first,
                "write every closure parameter type or omit them all",
            );
            return Err(());
        }
        let Some((ty, expected_params)) = expected.and_then(|ty| match self.t.kind(ty) {
            TyKind::Fn(params, ..) => Some((ty, params)),
            _ => None,
        }) else {
            if !self.defer_for_call_context() {
                self.refuse(
                    "LANG-11",
                    first,
                    "omitted closure parameter types need an expected callable type",
                );
            }
            return Err(());
        };
        if expected_params.iter().any(|&(_, ty)| has_hole(&self.t, ty)) {
            if !self.defer_for_call_context() {
                let shown = self.shown(ty);
                let message = format!(
                    "the expected callable `{shown}` still has an open parameter type: write the closure's parameter types"
                );
                self.refuse("LANG-11", first, message);
            }
            return Err(());
        }
        if expected_params.len() != params.len() {
            let count = |n| crate::decls::counted(n, "parameter");
            self.refuse_compared(
                "LANG-13",
                closure,
                count(params.len()),
                count(expected_params.len()),
                "the closure's parameter count does not fit the expected callable type",
            );
            return Err(());
        }
        Ok(Some(ty))
    }

    pub(in crate::body) fn step_argument(&mut self, arg: NodeId, mode: Mode) -> NodeId {
        if self.kind(arg) == NodeKind::StepsArgument {
            if mode != Mode::Steps {
                self.refuse_compared(
                    "OWN-7",
                    arg,
                    "steps",
                    mode.keyword(),
                    "this parameter takes no `steps` mark",
                );
            }
            self.kids(arg)[0]
        } else {
            if mode == Mode::Steps {
                self.refuse_compared(
                    "OWN-7",
                    arg,
                    self.written_mode(arg),
                    "steps",
                    "this parameter needs a `steps` argument",
                );
            }
            arg
        }
    }
}

impl Cx<'_, '_, '_> {
    /// A partial type can guide a structured value or a parenthesized call.
    pub(in crate::body) fn structured_argument(&self, n: NodeId, ty: TyId) -> bool {
        let mut inner = n;
        while self.kind(inner) == NodeKind::Group {
            inner = self.kids(inner)[0];
        }
        (inner != n && self.kind(inner) == NodeKind::Call)
            || matches!(self.kind(inner), NodeKind::Array | NodeKind::RepeatArray)
                && self.list_literal_item(ty).is_some()
            || matches!(
                self.t.kind(ty),
                TyKind::Fn(..) | TyKind::Tuple(_) | TyKind::Array(..)
            )
    }
}
