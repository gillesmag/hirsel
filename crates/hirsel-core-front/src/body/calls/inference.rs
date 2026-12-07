//! Find types from sibling arguments when an operand needs context. Each actual
//! argument is checked and emitted in source order.
use super::*;

pub(super) struct ArgumentInference {
    pub(super) found: Vec<Option<TyId>>,
    pub(super) hinted: Vec<bool>,
    pub(super) through: usize,
    pub(super) stalled: bool,
}

#[derive(Default)]
pub(in crate::body) struct DiscoveryState {
    pub(in crate::body) active: Option<bool>,
    pub(in crate::body) open: HashMap<OpenDiscoveryKey, OpenDiscoveryResult>,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(in crate::body) enum OpenDiscoveryKey {
    ExprNone(NodeId),
    ExprHinted(NodeId, Want),
    CallHinted(NodeId, TyId),
}

#[derive(Clone, Copy)]
pub(in crate::body) struct OpenDiscoveryResult {
    ty: TyId,
    clean: bool,
    waiting: bool,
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
        if let Some(waiting) = &mut self.discovery.active {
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
        let outer_real = self.discovery.active.is_none();
        let mut inferred = found.to_vec();
        let mut hinted = vec![false; args.len()];
        hinted[first] = true;
        if outer_real
            && self.has_cached_open_discovery(g, first, expression, want, &inferred, roots)
        {
            match self.discover_argument_type(g, first, expression, want, &mut inferred, roots) {
                Discovery::Unavailable => return None,
                Discovery::Typed(synthesised) => {
                    let expected = self.known_rooted(g.params[first].ty, &inferred, roots)?;
                    if synthesised != Some(expected) {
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
            let (result, _, _) = self.probe(|probe| {
                probe.infer_remaining_siblings(
                    g, args, first, expression, want, found, inferred, hinted, roots,
                )
            });
            return Some(result);
        }
        if outer_real {
            let (result, _, _) = self.probe(|probe| {
                probe.infer_sibling_arguments_in_probe(
                    true, g, args, first, expression, want, found, inferred, hinted, roots,
                )
            });
            return result;
        }
        self.infer_sibling_arguments_in_probe(
            false, g, args, first, expression, want, found, inferred, hinted, roots,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn infer_sibling_arguments_in_probe(
        &mut self,
        outer_real: bool,
        g: &FnDecl,
        args: &[NodeId],
        first: usize,
        expression: NodeId,
        want: Option<Want>,
        found: &[Option<TyId>],
        mut inferred: Vec<Option<TyId>>,
        hinted: Vec<bool>,
        roots: &[Option<TyId>],
    ) -> Option<ArgumentInference> {
        match self.discover_argument_type(g, first, expression, want, &mut inferred, roots) {
            Discovery::Unavailable => return None,
            Discovery::Typed(synthesised) => {
                let expected = self.known_rooted(g.params[first].ty, &inferred, roots)?;
                // Feeding a converted type back into an independent expression
                // can change the inference of its inner calls.
                if outer_real && synthesised != Some(expected) {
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
        Some(self.infer_remaining_siblings(
            g, args, first, expression, want, found, inferred, hinted, roots,
        ))
    }

    #[allow(clippy::too_many_arguments)]
    fn infer_remaining_siblings(
        &mut self,
        g: &FnDecl,
        args: &[NodeId],
        first: usize,
        expression: NodeId,
        want: Option<Want>,
        found: &[Option<TyId>],
        mut inferred: Vec<Option<TyId>>,
        mut hinted: Vec<bool>,
        roots: &[Option<TyId>],
    ) -> ArgumentInference {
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
        ArgumentInference {
            found: inferred,
            hinted,
            through: args.len(),
            stalled,
        }
    }

    fn argument_expression(&self, argument: NodeId) -> NodeId {
        match self.kind(argument) {
            NodeKind::StepsArgument | NodeKind::BytesArgument => self.kids(argument)[0],
            _ => argument,
        }
    }

    fn may_use_argument_rooted(&self, mode: Mode, e: NodeId) -> bool {
        let unary = (self.kind(e) == NodeKind::Unary).then(|| self.token_text(e));
        match mode {
            Mode::Mut => true,
            _ if unary == Some("mut") => true,
            Mode::View if unary == Some("view") => true,
            Mode::View | Mode::Take if unary.is_none() => self.may_be_place(e),
            _ => false,
        }
    }

    fn may_be_place(&self, n: NodeId) -> bool {
        match self.kind(n) {
            NodeKind::Group | NodeKind::Ascription => self.may_be_place(self.kids(n)[0]),
            NodeKind::Path => !matches!(
                self.resolved(n),
                Some(u) if !matches!(u.target, Target::Missing | Target::Binder(_))
            ),
            NodeKind::Projection | NodeKind::Index => true,
            _ => false,
        }
    }

    fn has_cached_open_discovery(
        &mut self,
        g: &FnDecl,
        i: usize,
        e: NodeId,
        want: Option<Want>,
        found: &[Option<TyId>],
        roots: &[Option<TyId>],
    ) -> bool {
        let mode = match g.params[i].mode {
            Mode::Steps => Mode::View,
            mode => mode,
        };
        if self.may_use_argument_rooted(mode, e) {
            return false;
        }
        let key = self.open_argument_key(e, g, i, want, found, roots);
        self.discovery.open.contains_key(&key)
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
        if !self.may_use_argument_rooted(mode, e) {
            let key = self.open_argument_key(e, g, i, want, found, roots);
            let cached = if let Some(&entry) = self.discovery.open.get(&key) {
                entry
            } else {
                let ((ty, _), clean, waiting) = self.probe(|probe| probe.eval_open_key(key));
                let entry = OpenDiscoveryResult { ty, clean, waiting };
                self.discovery.open.insert(key, entry);
                entry
            };
            let operand = self.inference_operand_type(g, i, cached.ty);
            let matched = self.unify_rooted(pt, operand, &mut trial, roots);
            let checked = matched && cached.clean;
            if checked {
                found.copy_from_slice(&trial);
            }
            return match (checked, cached.waiting) {
                (true, true) => Discovery::Waiting,
                (true, false) => Discovery::Typed(Some(cached.ty)),
                _ => Discovery::Unavailable,
            };
        }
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

    pub(in crate::body) fn needs_operand_context(&mut self, n: NodeId) -> bool {
        let key = OpenDiscoveryKey::ExprNone(n);
        let found = if let Some(&entry) = self.discovery.open.get(&key) {
            entry
        } else {
            let ((ty, _), clean, waiting) = self.probe(|probe| probe.expr(n, None));
            let entry = OpenDiscoveryResult { ty, clean, waiting };
            self.discovery.open.insert(key, entry);
            entry
        };
        !found.clean || found.waiting || found.ty == ERROR || has_hole(&self.t, found.ty)
    }

    /// Type with `check` in a scratch checker, in discovery. It shares this
    /// checker's type arena so its types remain valid; its ownership changes,
    /// diagnostics and any IR stay private. Also returns whether it refused
    /// nothing, and whether an expression kept a type open for its context.
    pub(in crate::body) fn probe<R>(
        &mut self,
        check: impl FnOnce(&mut Cx<'c, 'a, '_>) -> R,
    ) -> (R, bool, bool) {
        if self.discovery.active.is_some() && self.capture_frame.is_none() {
            return self.probe_in_place(check);
        }
        #[cfg(test)]
        {
            self.out.probe_clones += 1;
        }
        let mut emitter = Emitter::new();
        let mut probe = Cx::new(self.p, self.definition, &mut emitter);
        std::mem::swap(&mut self.t, &mut probe.t);
        std::mem::swap(&mut self.discovery.open, &mut probe.discovery.open);
        std::mem::swap(&mut self.synth, &mut probe.synth);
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
        // The copied bindings' loan ranges index this arena, and their places
        // and anchor facts refer to the copied steps and anchors above.
        probe.patterns.loans.clone_from(&self.patterns.loans);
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
        probe.discovery.active = Some(false);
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
        #[cfg(test)]
        {
            self.out.probe_clones += probe.out.probe_clones;
        }
        std::mem::swap(&mut self.synth, &mut probe.synth);
        std::mem::swap(&mut self.discovery.open, &mut probe.discovery.open);
        std::mem::swap(&mut self.t, &mut probe.t);
        (result, clean, probe.discovery.active == Some(true))
    }

    /// Reuse the active scratch checker for nested or sibling discovery probes,
    /// rolling back ephemeral ownership, diagnostic and control-flow state.
    fn probe_in_place<R>(
        &mut self,
        check: impl FnOnce(&mut Cx<'c, 'a, '_>) -> R,
    ) -> (R, bool, bool) {
        let log_mark = self.log.len();
        let scope_slots_len = self.scope_slots.len();
        let step_scopes_len = self.step_scopes.len();
        let freezes_len = self.freezes.len();
        let steps_len = self.steps.len();
        let owners_len = self.owners.len();
        let array_parts_len = self.array_parts.len();
        let scalar_calls_len = self.scalar_calls.len();
        let refusals_len = self.out.refusals.len();
        let gaps_len = self.out.gaps.len();
        let saved_resource = self.out.resource_refusal.take();
        let saved_broken = std::mem::replace(&mut self.broken, false);
        let saved_dead = std::mem::replace(&mut self.dead, false);
        let saved_halted = self.halted.take();
        let saved_node = self.node;
        let saved_cur = self.cur;
        let open_len = self.open.len();
        let open_anchors_len = self.open_anchors.len();
        let saved_discovery = self.discovery.active.replace(false);
        let saved_joining = self.joining.take();
        let saved_direct_call = self.direct_call.take();
        let saved_direct_args = std::mem::take(&mut self.direct_args);
        let saved_resolved = self.resolved_operand.take();
        let saved_stepped = self.stepped_temporary.take();
        let saved_mapped = self.mapped_error.take();
        let saved_dest = self.destination.take();
        let saved_wrapping = self.wrapping.take();
        let saved_pending = self.pending.take();
        let saved_column_mut = std::mem::replace(&mut self.column_mut, false);
        let saved_diag_callee = self.diagnostic_callee.take();
        let saved_guard = self.patterns.guard;
        let saved_depth = self.depth;
        let saved_born = self.born;
        let saved_frame_level = self.frame_level;
        let saved_waited = self.waited;
        let saved_has_work_code = self.has_work_code;
        let saved_anchors_last = self.anchors.last;
        let saved_anchors_place = self.anchors.place.take();
        let frames_len = self.frames.len();
        let saved_frames: Vec<(Option<TyId>, bool)> =
            self.frames.iter().map(|f| (f.ty, f.left)).collect();

        let result = check(self);

        let clean = self.out.refusals.len() == refusals_len
            && self.out.gaps.len() == gaps_len
            && self.out.resource_refusal.is_none();
        let waiting = self.discovery.active == Some(true);

        self.undo(log_mark);
        for &slot in &self.scope_slots[scope_slots_len..] {
            self.vars[slot as usize] = None;
        }
        self.scope_slots.truncate(scope_slots_len);
        self.step_scopes.truncate(step_scopes_len);
        self.freezes.truncate(freezes_len);
        self.steps.truncate(steps_len);
        self.owners.truncate(owners_len);
        self.array_parts.truncate(array_parts_len);
        self.scalar_calls.truncate(scalar_calls_len);
        self.out.refusals.truncate(refusals_len);
        self.out.gaps.truncate(gaps_len);
        self.out.resource_refusal = saved_resource;
        self.broken = saved_broken;
        self.dead = saved_dead;
        self.halted = saved_halted;
        self.node = saved_node;
        self.cur = saved_cur;
        self.open.truncate(open_len);
        self.open_anchors.truncate(open_anchors_len);
        self.discovery.active = saved_discovery;
        self.joining = saved_joining;
        self.direct_call = saved_direct_call;
        self.direct_args = saved_direct_args;
        self.resolved_operand = saved_resolved;
        self.stepped_temporary = saved_stepped;
        self.mapped_error = saved_mapped;
        self.destination = saved_dest;
        self.wrapping = saved_wrapping;
        self.pending = saved_pending;
        self.column_mut = saved_column_mut;
        self.diagnostic_callee = saved_diag_callee;
        self.patterns.guard = saved_guard;
        self.depth = saved_depth;
        self.born = saved_born;
        self.frame_level = saved_frame_level;
        self.waited = saved_waited;
        self.has_work_code = saved_has_work_code;
        self.anchors.last = saved_anchors_last;
        self.anchors.place = saved_anchors_place;
        self.frames.truncate(frames_len);
        for (frame, (ty, left)) in self.frames.iter_mut().zip(saved_frames) {
            frame.ty = ty;
            frame.left = left;
        }

        (result, clean, waiting)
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

    pub(super) fn lends_byte_literal(&self, g: &FnDecl, i: usize, n: NodeId) -> bool {
        g.params[i].mode == Mode::View
            && !g.params[i].bytes
            && !g.anchors.contains(&(i as u32))
            && self.byte_argument_literal(n)
    }

    fn open_argument_key(
        &mut self,
        e: NodeId,
        g: &FnDecl,
        i: usize,
        want: Option<Want>,
        found: &[Option<TyId>],
        roots: &[Option<TyId>],
    ) -> OpenDiscoveryKey {
        let pt = g.params[i].ty;
        let borrow = self.lends_byte_literal(g, i, e);
        if let Some(hint) = want.and_then(|w| self.payload_argument(g.result, pt, w)) {
            OpenDiscoveryKey::ExprHinted(e, hint.borrowing_bytes(borrow))
        } else if borrow && let Some(bytes) = self.byte_literal_ty() {
            OpenDiscoveryKey::ExprHinted(e, Want::new(bytes).borrowing_bytes(true))
        } else if self.structured_argument(e, pt)
            || matches!(self.kind(e), NodeKind::Closure | NodeKind::ScopedClosure)
            || self.kind(e) == NodeKind::Path
                && matches!(self.p.target(self.at, e), Some(Target::Definition(id))
                    if matches!(self.p.by_definition[id.0 as usize], Some(Def::Fn(_))))
        {
            let ty = self.partial_rooted(pt, found, roots);
            OpenDiscoveryKey::ExprHinted(e, Want::new(ty))
        } else if self.kind(e) == NodeKind::Call {
            let ty = self.partial_rooted(pt, found, roots);
            OpenDiscoveryKey::CallHinted(e, ty)
        } else {
            OpenDiscoveryKey::ExprNone(e)
        }
    }

    fn eval_open_key(&mut self, key: OpenDiscoveryKey) -> (TyId, Option<ValueId>) {
        match key {
            OpenDiscoveryKey::ExprNone(e) => self.expr(e, None),
            OpenDiscoveryKey::ExprHinted(e, want) => self.expr_hinted(e, Some(want)),
            OpenDiscoveryKey::CallHinted(e, ty) => {
                self.out.counts.nodes += 1;
                self.call(e, expect(ty))
            }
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
        let key = self.open_argument_key(e, g, i, want, found, roots);
        if self.discovery.active.is_some()
            && let Some(&entry) = self.discovery.open.get(&key)
            && entry.clean
        {
            if entry.waiting {
                self.defer_for_call_context();
            }
            return (entry.ty, None);
        }
        self.eval_open_key(key)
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
