use super::{types::open_type_parameters, *};
mod clone;
mod codec;
pub(super) use codec::is_codec_of;
pub(super) mod comparison;
mod data_decode;
mod diagnostics;
mod emit;
pub(super) mod inference;
mod numeric;
mod substitution;
use substitution::contained;

#[derive(Clone, Copy)]
pub(super) enum DiagnosticCallee {
    Named(usize, NodeId, Option<Want>),
    Value(TyId, NodeId),
}

#[derive(Default)]
pub(super) struct CallScratch {
    pub(super) found: Vec<Option<TyId>>,
    pub(super) checked: Vec<bool>,
    pub(super) vals: Vec<Option<ValueId>>,
    pub(super) later: Vec<(usize, NodeId)>,
    pub(super) tys: Vec<TyId>,
    pub(super) params: Vec<(Mode, TyId)>,
    pub(super) roots: Vec<Option<TyId>>,
    pub(super) ir_params: Vec<Param>,
    pub(super) ir_args: Vec<Arg>,
}

impl<'c, 'a> Cx<'c, 'a, '_> {
    pub(super) fn call(&mut self, n: NodeId, want: Option<Want>) -> (TyId, Option<ValueId>) {
        let mut scratch = self.call_scratch.pop().unwrap_or_default();
        let c = self.kids(n);
        let target = self.call_target(c[0]);
        if self.writer_call_target(target) && !self.writer_placed(n) {
            self.refuse(
                "MEM-4",
                n,
                "a writer call's Result is the operand of a `?` or the returned tail",
            );
        }
        let previous = self.diagnostic_callee.take();
        let result = self.call_inner(n, c[0], target, &c[1..], want, &mut scratch);
        self.diagnostic_callee = previous;
        self.call_scratch.push(scratch);
        result
    }

    /// LANG-18: apply a `?=>` path mapper `m` to the error payload `value` of type
    /// `error`, as the call `m(take x)` checked against `expect(mapped)`.
    pub(super) fn apply_mapper(
        &mut self,
        n: NodeId,
        mapper: NodeId,
        error: TyId,
        value: Option<ValueId>,
        mapped: TyId,
    ) -> (TyId, Option<ValueId>) {
        let destination = self.destination.take();
        self.mapped_error = Some((n, error, value));
        let mut scratch = self.call_scratch.pop().unwrap_or_default();
        let previous = self.diagnostic_callee.take();
        let target = self.call_target(mapper);
        let result = self.call_inner(n, mapper, target, &[n], expect(mapped), &mut scratch);
        self.diagnostic_callee = previous;
        self.call_scratch.push(scratch);
        // A refused mapper leaves its argument unread; it is not owned here.
        self.mapped_error = None;
        self.destination = destination;
        result
    }

    pub(super) fn call_target(&self, callee: NodeId) -> Option<&'c Target> {
        let (callee, _) = self.item.tree.callee_parts(callee);
        if self.kind(callee) != NodeKind::Path {
            return None;
        }
        let resolved = self.resolved(callee)?;
        if matches!(resolved.target, Target::Definition(_))
            && resolved.projections.start != resolved.projections.end
        {
            return None;
        }
        Some(&resolved.target)
    }

    fn lend_direct_argument(&self, call: u32, at: At) -> bool {
        let Some((active, destination)) = self.direct_call else {
            return false;
        };
        if active != call {
            return false;
        }
        let Some(destination) = destination else {
            return true;
        };
        let Binding::Slot(Some(argument)) = self.var(at.place.slot).binding else {
            return false;
        };
        at.place.len == 0
            && matches!(self.b.addresses[argument.index()].base,
                AddressBase::Slot(slot) if slot != destination)
    }

    fn call_inner(
        &mut self,
        n: NodeId,
        head: NodeId,
        target: Option<&'c Target>,
        args: &[NodeId],
        want: Option<Want>,
        scratch: &mut CallScratch,
    ) -> (TyId, Option<ValueId>) {
        self.out.counts.calls += 1;
        self.out.counts.uses += 1;
        let p: &'c Program<'a> = self.p;
        let (callee, types) = self.item.tree.callee_parts(head);
        if !types.is_empty()
            && !matches!(target, Some(Target::Missing))
            && self.named_callee(callee).is_none()
        {
            self.refuse_explicit_callee(head);
            return (ERROR, None);
        }
        let f = match target {
            Some(Target::Definition(id)) => match p.by_definition[id.0 as usize].as_ref() {
                Some(Def::Fn(f)) => *f as usize,
                Some(Def::Type(d)) => return self.construct_record(n, *d, want),
                // A constant is a value, so use the ordinary callable type check.
                None => return self.call_value(n, callee, args, false, None, scratch),
            },
            Some(Target::Missing) => {
                self.halt();
                return (ERROR, None);
            }
            Some(&Target::ContextualConstructor { name, module }) => {
                return self.construct_variant(n, name, module, args, want);
            }
            _ => return self.call_value(n, callee, args, false, None, scratch),
        };
        if self.refuse_private_call(&p.fns[f], n) {
            return (ERROR, None);
        }
        self.diagnostic_callee = Some(DiagnosticCallee::Named(f, n, want));
        if !self.seed_call(f, head, types, scratch) {
            return (ERROR, None);
        }
        let source_function = f;
        let (f, reflect) = self.pack_call_overload(f, want);
        // Reflection's private slot is the handle, not the source declaration's F.
        let reflect_pin = if reflect && f != source_function && !types.is_empty() {
            scratch.checked[0] = false;
            scratch.found[0].take()
        } else {
            None
        };
        if f != source_function && !reflect && !types.is_empty() {
            scratch.checked.fill(false);
            self.determined(f, &scratch.found, &mut scratch.checked, types[0], types[0]);
        }
        let source_flags = p.fn_flags(source_function);
        if source_flags & crate::FN_CORE_CODE_DISPATCH != 0
            && let Some((&slot, arguments)) = args.split_first()
        {
            let hint = self.known_rooted(p.fns[f].params[0].ty, &scratch.found, &[]);
            return self.call_value(n, slot, arguments, true, hint.and_then(expect), scratch);
        }
        let flags = if f == source_function {
            source_flags
        } else {
            p.fn_flags(f)
        };
        if flags & crate::FN_CORE_ASSERT != 0 {
            self.mark_assert(f, args);
        }
        let g = &p.fns[f];
        self.diagnostic_callee = Some(DiagnosticCallee::Named(f, n, want));
        if !self.admit_type(g.callable, n) {
            return (ERROR, None);
        }
        self.calls_marked(f, n);
        if flags & crate::FN_CALLABLE_HAS_ERROR != 0 {
            // The callee's signature owns the diagnostic.
            self.inherited_refusal = true;
            self.halt();
            return (ERROR, None);
        }
        if flags & crate::FN_CORE_ASSERT != 0
            && let [cond, message] = *args
        {
            self.builtin_use(f, n);
            return self.assert_message(cond, message, n);
        }
        // MEM-4: `emit(take w, x)` writes the literal `x` in place; it is a form.
        if flags & crate::FN_CORE_EMIT != 0 {
            self.builtin_use(f, n);
            return self.emit_form(n, f, args, want, &mut scratch.found);
        }
        if flags & crate::FN_CORE_PUT != 0 {
            self.builtin_use(f, n);
            return self.put_form(n, f, args, want, &mut scratch.found);
        }
        if g.body.is_none()
            && let Some(op) = core_ops::simd_call(p.core_operations[f])
        {
            return self.simd_call(op, f, n, args, want, &mut scratch.found);
        }
        if flags & crate::FN_CORE_CODE_CALLABLE != 0 {
            self.flow_callable(n);
        }
        // A result rooted in a Region parameter is rooted in the region its argument
        // names (MEM-6); `rooted` lists those parameters.
        if !g.region_anchors.is_empty() {
            let unrooted = g.region_anchors.iter().any(|&r| {
                matches!(self.t.kind(r), TyKind::Region(Root::Parameter(i))
                    if matches!(self.t.kind(g.params[*i as usize].ty), TyKind::Adt(d, _)
                        if self.p.decls[d.index()].role == Some(Role::Region))
                    && args.get(*i as usize).is_none_or(|&e| self.region_argument_path(e).is_none()))
            });
            if unrooted {
                return self.gap_ty(
                    n,
                    "a call result rooted in a Region expression is not built",
                );
            }
        }
        if self.patterns.guard && flags & crate::FN_HAS_NON_VIEW_PARAM != 0 {
            self.refuse(
                "LANG-17",
                n,
                "a match guard cannot call a take or mut parameter",
            );
            return (ERROR, None);
        }
        // LANG-11: one argument per parameter; a missing one is refused at the call's
        // `)`, an extra one at the first extra argument. A missing capability is CAP-1:
        // authority is reached only through a capability argument.
        if args.len() < g.params.len() {
            self.refuse_missing_call_arguments(n, g, args.len());
            return (ERROR, None);
        }
        if args.len() > g.params.len() {
            let k = g.params.len();
            let message = format!("expected {k} arguments");
            self.refuse_arity_at(self.span(args[k]), args.len(), k, message);
            return (ERROR, None);
        }
        if !self.mapper_mode(n, g.params.first().map(|q| q.mode)) {
            return (ERROR, None);
        }
        if flags & (crate::FN_CORE_CODE_BIND | crate::FN_RUNNER_BOUND_ADAPTER) != 0 {
            let fixed = (!types.is_empty()).then(|| self.partial(g.result, &scratch.found));
            let (ty, value) = self.code_bind(
                f,
                args[0],
                fixed.and_then(expect).or(want),
                flags & crate::FN_CORE_CODE_BIND == 0,
                n,
            );
            if let Some(fixed) = fixed {
                self.coerce(ty, Want::new(fixed), args[0]);
            }
            return (ty, value);
        }
        if flags & crate::FN_CORE_CODE_DESCRIBE != 0 {
            self.builtin_use(f, n);
            let want = want.and_then(|w| self.expected_part(g.result, w).map(|_| w.ty));
            let fixed = (!types.is_empty()).then(|| self.partial(g.result, &scratch.found));
            let (ty, value) = self.code_describe(g.result, args[0], fixed.or(want), n);
            if let Some(fixed) = fixed {
                self.coerce(ty, Want::new(fixed), args[0]);
            }
            return (ty, value);
        }
        if flags & crate::FN_STD_STORAGE_TO != 0 {
            let owner = (!types.is_empty()).then(|| self.partial(g.params[0].ty, &scratch.found));
            return self.storage_to_descriptor(g.result, args[0], args[1], n, owner);
        }
        if flags & crate::FN_CORE_TEMPLATE_SINK != 0
            && let Some(result) = self.template_sink(f, args, n)
        {
            return result;
        }
        if g.waits && !self.fd.waits && !self.entry {
            let message = "calls a `waits` function but is not declared `waits`";
            self.refuse_compared("LANG-8", n, "not waits", "waits", message);
        }
        if flags & crate::FN_STD_FORMAT_WRITE != 0 {
            return self.format_write(f, args[0], args[1], n);
        }
        if g.has_region_parameters {
            self.call_region_roots(g.params.iter().map(|p| p.ty), args, &mut scratch.roots);
        } else {
            scratch.roots.clear();
        }
        let CallScratch {
            roots,
            found,
            checked,
            vals,
            later,
            tys,
            ..
        } = scratch;
        vals.clear();
        vals.resize(args.len(), None);
        later.clear();
        tys.clear();
        self.call_seq += 1;
        let call = self.call_seq;
        let holds = self.freezes.len();
        // The expected result fixes what it can before argument inference (LANG-11).
        if let Some(w) = want {
            if let Some(result) = self.expected_part(g.result, w) {
                self.unify_rooted(result, w.ty, found, roots);
            }
            self.determined(f, found, checked, n, n);
        }
        // With no width from context, retain the original u64 word read.
        if matches!(found.as_slice(), [None]) && flags & crate::FN_CORE_LIST_WORD != 0 {
            found[0] = Some(scalar(Scalar::U64));
        }
        // A copyable view argument read from a place is passed by that place's
        // address when nothing can write the place before the callee returns:
        // every parameter views, every argument is evaluated without a write,
        // the callee does not wait, and any supplied result is a field of a
        // fresh aggregate. Each lent argument names a different slot from the result.
        // That every argument is plain data is known only once the arguments
        // are typed; otherwise the passed places are snapshotted after the
        // arguments, which no argument wrote.
        let fresh = self.fresh_destination_root(n);
        let direct = g.body.is_some()
            && !g.waits
            && g.params
                .iter()
                .all(|q| matches!(q.mode, Mode::View | Mode::Steps | Mode::Bytes))
            && (self.expression_destination(n).is_none() || fresh.is_some())
            && args.iter().all(|&a| self.writes_nothing(a));
        let outer_call = std::mem::replace(&mut self.direct_call, direct.then_some((call, fresh)));
        let outer_args = std::mem::take(&mut self.direct_args);
        let mut push = None;
        let mut replacement = None;
        let prior_refusals = self.out.refusals.len();
        let mut inferred: Option<inference::ArgumentInference> = None;
        for (i, &a) in args.iter().enumerate() {
            let anchored = g.anchors.contains(&(i as u32));
            let a_mode = g.params[i].mode;
            let a = self.step_argument(a, a_mode);
            let a_mode = if a_mode == Mode::Steps {
                Mode::View
            } else {
                a_mode
            };
            let e = match (self.kind(a), g.params[i].bytes) {
                (NodeKind::LabelledArgument, _) => {
                    // The resolver already refuses labels on ordinary calls (LANG-9).
                    self.halt();
                    continue;
                }
                (NodeKind::BytesArgument, true) => self.kids(a)[0],
                // A missing or extra mark is refused at the argument (OWN-7); the
                // argument is still typed against its parameter.
                (NodeKind::BytesArgument, false) => {
                    let mode = g.params[i].mode.keyword();
                    let message = "this parameter takes no `bytes` mark";
                    self.refuse_compared("OWN-7", a, "bytes", mode, message);
                    self.kids(a)[0]
                }
                (_, true) => {
                    let message = "this parameter needs a `bytes` argument";
                    self.refuse_compared("OWN-7", a, self.written_mode(a), "bytes", message);
                    a
                }
                _ => a,
            };
            if self.argument_rooted(
                a_mode,
                g.params[i].ty,
                call,
                i,
                e,
                found,
                &mut vals[i],
                roots,
                anchored,
            ) {
                if anchored {
                    let fact = self.anchor_argument(e);
                    if fact != 0 {
                        self.anchors.expressions.insert(e, fact);
                    }
                }
                self.step_callback(g.params[i].ty, vals[i], e);
                self.activate(vals[i], call, e);
                self.determined(f, found, checked, e, n);
                continue;
            }
            let pt = g.params[i].ty;
            let mut fixed = self.known_rooted(pt, found, roots);
            if fixed.is_none()
                && inferred.as_ref().is_none_or(|plan| i >= plan.through)
                && i + 1 < args.len()
                && self.can_wait_for_argument_type(e)
            {
                inferred = self.infer_sibling_arguments(g, args, i, e, want, found, roots);
            }
            if inferred.as_ref().is_some_and(|inference| inference.stalled) {
                continue;
            }
            let contextual = inferred
                .as_ref()
                .filter(|inference| inference.hinted[i])
                .map(|inference| inference.found.as_slice());
            let from_discovery = fixed.is_none() && contextual.is_some();
            if let Some(contextual) = contextual {
                fixed = fixed.or_else(|| self.known_rooted(pt, contextual, roots));
            }
            // A bracket literal may admit storage. Emit it in argument order
            // once sibling discovery has supplied its expected element type.
            if fixed.is_none() && reflect_pin.is_none() && self.defer_call_argument(e) {
                later.push((i, e));
                continue;
            }
            if from_discovery
                && self.discovery.active.is_some()
                && let Some(ty) = fixed
            {
                self.arg_ty_rooted(pt, ty, e, found, roots);
                self.determined(f, found, checked, e, n);
                continue;
            }
            vals[i] = match fixed {
                Some(t) => {
                    let view = g.params[i].mode == Mode::View
                        && !matches!(self.t.kind(t), TyKind::View(_));
                    let w = Want {
                        view,
                        ..Want::new(t)
                    }
                    .borrowing_bytes(self.lends_byte_literal(g, i, e));
                    let place = if i == 1
                        && flags & crate::FN_CORE_LIST_PUSH != 0
                        && let Some(header) = vals[0]
                        && self.can_construct(e)
                    {
                        push = self.list_push_destination(t, header, e);
                        push.map(|(_, to, _)| to)
                    } else if i == 2
                        && flags & crate::FN_CORE_LIST_SET != 0
                        && let (Some(header), Some(index)) = (vals[0], vals[1])
                        && self.can_construct(e)
                    {
                        replacement = self.list_replacement(t, header, index, e);
                        replacement.map(|slot| slot.slot)
                    } else {
                        None
                    };
                    let (ty, value) = self.argument_into(call, e, w, place);
                    if from_discovery {
                        let ty = self.inference_operand_type(g, i, ty);
                        self.arg_ty_rooted(pt, ty, e, found, roots);
                        self.determined(f, found, checked, e, n);
                    }
                    value
                }
                None => {
                    let (at, mut v) = if let Some(pin) = reflect_pin {
                        let hint = self.reflect_operand_hint(source_function, e, pin);
                        self.expr_hinted(e, expect(hint))
                    } else {
                        self.open_argument(e, g, i, want, contextual.unwrap_or(found), roots)
                    };
                    let inferred = self.inference_operand_type(g, i, at);
                    if let Err(failure) = self.match_argument(pt, inferred, found, roots) {
                        let before = self.partial_rooted(pt, found, roots);
                        let message = if self.holder_payload(inferred).is_some()
                            || self
                                .result_parts(inferred)
                                .is_some_and(|(_, ok, _)| self.holder_payload(ok).is_some())
                        {
                            "a type parameter is determined twice differently; ascribe the holder or bind it with a written type first"
                        } else {
                            "a type parameter is determined twice differently"
                        };
                        self.refuse_argument(e, failure, inferred, before, message);
                    } else if let Some(t) = self.known_rooted(pt, found, roots) {
                        let view = g.params[i].mode == Mode::View
                            && !matches!(self.t.kind(t), TyKind::View(_));
                        self.coerce(
                            at,
                            Want {
                                view,
                                ..Want::new(t)
                            },
                            e,
                        );
                        // Inference fixed the target; a type check alone does not
                        // turn an eight-byte code word into its scoped carrier.
                        if !anchored && self.plain_view(at, inferred) {
                            v = self.read_plain_view(inferred, v, e);
                        }
                        if self.plain_callable_fit(inferred, t) {
                            v = self.fit_plain_callable(v, t, e);
                        }
                    }
                    self.determined(f, found, checked, e, n);
                    v
                }
            };
            if anchored {
                let fact = self.anchor_argument(e);
                if fact != 0 {
                    self.anchors.expressions.insert(e, fact);
                }
            }
            self.step_callback(g.params[i].ty, vals[i], e);
            self.activate(vals[i], call, e);
        }
        self.direct_call = outer_call;
        let passed = std::mem::replace(&mut self.direct_args, outer_args);
        if !passed.is_empty() {
            let plain = (0..g.params.len()).all(|i| {
                let t = self.partial_rooted(g.params[i].ty, found, roots);
                t != ERROR && t != HOLE && self.type_kind(t) == Kind::Plain
            });
            if !plain && self.live() {
                for (i, id, e) in passed {
                    vals[i] = vals[i].map(|from| self.snapshot(from, id, e));
                }
            }
        }
        // A refused argument could have fixed the type of a deferred literal.
        let argument_refused = self.out.refusals.len() != prior_refusals;
        if argument_refused {
            self.explain_nested_results(prior_refusals, n, g, args, want, !types.is_empty());
        }
        for &(i, e) in later.iter() {
            match self.known_rooted(g.params[i].ty, found, roots) {
                Some(t) => vals[i] = self.expr(e, expect(t)).1,
                None if !argument_refused => {
                    self.refuse_detail(
                        "LANG-11",
                        e,
                        RefusalDetail::UntypedNumericLiteral,
                        "a literal argument needs a fixed parameter type; suffix its numbers",
                    );
                }
                None => {}
            }
        }
        if flags & crate::FN_CORE_INLINE_AS_LIST != 0
            && let [Some(array), element] = found.as_mut_slice()
            && let TyKind::Array(item, _) = *self.t.kind(*array)
        {
            if element.is_some_and(|ty| ty != item) {
                self.refuse(
                    "LANG-11",
                    n,
                    "the list and inline array must have the same element type",
                );
            } else {
                *element = Some(item);
                self.determined(f, found, checked, n, n);
            }
        }
        let mut undetermined = open_type_parameters(g, found).next().is_some();
        let discovering = undetermined && self.defer_for_call_context();
        // Let sibling arguments and arms fix the expected type before defaulting clone's result.
        if !discovering
            && flags & crate::FN_CORE_CLONE != 0
            && g.path.0.name == "clone"
            && let [Some(source), result @ None] = found.as_mut_slice()
        {
            *result = Some(*source);
            undetermined = false;
        }
        // Region generics are erased from the instance identity and may remain unconstrained when
        // they occur in neither a parameter nor the result. Preserve their generic roots for the
        // signature while refusing only open type generics (LANG-12).
        tys.extend(found.iter().enumerate().map(|(i, s)| {
            s.or_else(|| g.generics[i].region.then(|| self.t.mk(generic_arg(g, i))))
                .unwrap_or(ERROR)
        }));
        // A surrounding call keeps the refused result's shape for LANG-12 only.
        if undetermined && !discovering {
            if !self.broken {
                self.refuse_open_type_parameters(
                    n,
                    g,
                    found,
                    &open_type_parameters(g, found).collect::<Vec<_>>(),
                );
            } else if self.open_result.is_some() {
                self.carry_open_call(n, g, args, found);
            }
        }
        // The call completes: its arguments' holds end, except an argument the scoped
        // result is anchored to. A view argument stays frozen, and a `mut` argument's
        // loan becomes a freeze in this same step, before any later sibling is
        // checked; both last for the result's extent, whatever variant it holds
        // (OWN-10, OWN-11, OWN-20). A call that fails delivers no result, so no freeze outlives it.
        let anchors = &g.anchors;
        self.scalar_kept_views(holds, call, anchors);
        self.unfreeze(holds, |h| match h {
            Hold::CallView(c, i) | Hold::CallMut(c, i) if c == call => {
                anchors.contains(&i).then_some(Hold::View(Extent::Temp))
            }
            h => Some(h),
        });
        if discovering {
            return (self.partial_rooted(g.result, found, roots), None);
        }
        let result = if undetermined {
            ERROR
        } else {
            self.partial_rooted(g.result, found, roots)
        };
        if self.out.resource_refusal.is_some() || !self.admit_type(result, n) {
            return (ERROR, None);
        }
        if result == NEVER {
            self.dead = true;
        }
        if flags & crate::FN_CORE_FLOW_STAGE != 0 {
            self.flow_stage(args[6], vals[6]);
        }
        self.check_argument_admission(f, tys, undetermined, n);
        if !undetermined
            && flags & crate::FN_CORE_CLONE != 0
            && let Some(why) = self.clone_refusal(tys[0], tys[1], g.path.0.name == "clone_in")
        {
            self.refuse("MEM-17", n, why);
            return (result, None);
        }
        // `int.work_steps` is MEM-30's work charge, lowered with the core values.
        let builtin = flags & crate::FN_CORE_BUILTIN_INTRINSIC != 0;
        // A prefetch never fails, so it takes no step (MEM-30).
        if flags & crate::FN_CORE_PREFETCH == 0 {
            self.source_step(n);
        }
        if !undetermined && let Some(done) = self.data_call(f, tys, args, vals, result, n) {
            return done;
        }
        if !undetermined && let Some(pack) = self.pack_named_call(f, tys, args, vals, result, n) {
            return pack;
        }
        let v = if f != source_function && reflect && !undetermined {
            if let Some(pin) = reflect_pin
                && let TyKind::Adt(_, a) = self.t.kind(self.bare(tys[0]))
                && let Some(&actual) = a.first()
            {
                self.coerce(actual, Want::new(pin), args[0]);
            }
            self.pack_reflect_call(source_function, f, tys, vals, args[0], result, n)
        } else if let Some(replacement) = replacement {
            self.builtin_use(f, n);
            self.finish_list_replacement(tys[0], replacement, vals[2], n)
        } else if let Some((full, to, local)) = push
            && self.live()
            && let Some(header) = vals[0]
        {
            self.builtin_use(f, n);
            let direct = vals[1].and_then(|v| self.pointer_address(v)) == Some(to);
            self.list_push(
                tys[0],
                header,
                vals[1],
                n,
                Some((full, direct.then_some(local))),
            )
        } else if builtin {
            self.intrinsic(f, tys, vals, n)
        } else {
            self.emit_call(f, tys, vals, result, n)
        };
        if self.type_kind(result) == Kind::Scoped {
            if self.contains_callback(result) {
                self.returned_descriptor(v, &g.anchors, vals);
            }
            let mut fact = 0;
            for &i in &g.anchors {
                let argument = self.anchor_argument(args[i as usize]);
                fact = self.anchors.union(fact, argument);
            }
            if fact != 0 {
                if self.anchor_storage(result) {
                    self.keep_storage_anchors(fact, n);
                }
                self.anchors.expressions.insert(n, fact);
            }
        }
        (result, v)
    }

    /// Check argument `e` for a parameter of mode `mode` and type `pt` when its mode
    /// decides how (OWN-7): a `mut` loan, a place viewed or moved. False when `e` is an
    /// ordinary value, checked by the caller.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn argument(
        &mut self,
        mode: Mode,
        pt: TyId,
        call: u32,
        i: usize,
        e: NodeId,
        found: &mut [Option<TyId>],
        val: &mut Option<ValueId>,
    ) -> bool {
        self.argument_rooted(mode, pt, call, i, e, found, val, &[], false)
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn argument_rooted(
        &mut self,
        mode: Mode,
        pt: TyId,
        call: u32,
        i: usize,
        e: NodeId,
        found: &mut [Option<TyId>],
        val: &mut Option<ValueId>,
        roots: &[Option<TyId>],
        anchored: bool,
    ) -> bool {
        let unary = (self.kind(e) == NodeKind::Unary).then(|| self.token_text(e));
        match mode {
            Mode::Mut => {
                if unary != Some("mut") {
                    // Refused as written; a place here is neither read nor moved.
                    if !matches!(self.place(e), Ok(Some(_)) | Err(())) {
                        let _ = self.expr(e, None);
                    }
                    let message = "an argument for a `mut` parameter is `mut p`";
                    self.refuse_compared("OWN-7", e, self.written_mode(e), "mut", message);
                    return true;
                }
                let p = self.kids(e)[0];
                match self.place(p) {
                    Ok(Some(mut at)) => {
                        if let Some(payload) = self.payload_argument_at(at, pt, found, true) {
                            at = payload;
                        }
                        if at.shared {
                            self.refuse("OWN-8", e, "nothing is written through a view");
                            return true;
                        }
                        if !self.column_mut && self.ends_in_column(at) {
                            let message = "a column is lent `mut` only to `list.set_lanes`";
                            self.refuse("MEM-24", e, message);
                            self.arg_ty_rooted(pt, at.ty, e, found, roots);
                            return true;
                        }
                        self.use_place(at, Use::Mut(Hold::CallMut(call, i as u32)), e);
                        self.flow_expression(e, at.ty);
                        self.arg_ty_rooted(pt, at.ty, e, found, roots);
                        if self.live()
                            && at.ty.0 > HOLE.0
                            && matches!(
                                self.t.kind(self.bare(at.ty)),
                                TyKind::Fn(
                                    _,
                                    _,
                                    _,
                                    Callable::Plain
                                        | Callable::Own
                                        | Callable::OwnSend
                                        | Callable::ScopedView
                                )
                            )
                            && let Some(expected) = self.known_rooted(pt, found, roots)
                            && (self.plain_callable_fit(at.ty, expected)
                                || matches!(
                                    self.t.kind(self.bare(at.ty)),
                                    TyKind::Fn(
                                        _,
                                        _,
                                        _,
                                        Callable::Own | Callable::OwnSend | Callable::ScopedView
                                    )
                                ) && self.scoped_callable_view(at.ty, expected))
                        {
                            self.refuse(
                                "OWN-8",
                                e,
                                "a callable kind fit cannot borrow a different carrier as mut",
                            );
                            return true;
                        }
                        *val = if matches!(self.role_of(at.ty), Some((Role::Writer, _))) {
                            self.emit_place(at, e)
                        } else {
                            self.place_ptr(at, e)
                        };
                        self.mut_descriptor(at);
                    }
                    Ok(None) => {
                        let _ = self.expr(p, None);
                        self.refuse("OWN-7", e, "`mut` of an expression that is not a place");
                    }
                    Err(()) => {}
                }
                true
            }
            _ if unary == Some("mut") => {
                let _ = self.expr(self.kids(e)[0], None);
                let message = "`mut` is written only for a `mut` parameter";
                self.refuse_compared("OWN-7", e, "mut", mode.keyword(), message);
                true
            }
            Mode::View if unary == Some("view") => {
                // An explicit view where the parameter views anyway.
                let (t, v) = self.expr(e, None);
                let t = match self.t.kind(t) {
                    TyKind::View(x)
                        if mode == Mode::View && !matches!(self.t.kind(pt), TyKind::View(_)) =>
                    {
                        *x
                    }
                    _ => t,
                };
                // A plain parameter takes the value the view reads (OWN-7).
                *val = match self.rep(t) {
                    Ok(Rep::Scalar(_)) => self.read_plain_view(t, v, e),
                    _ => v,
                };
                self.arg_ty_rooted(pt, t, e, found, roots);
                if t.0 > HOLE.0
                    && let Some(expected) = self.known_rooted(pt, found, roots)
                {
                    if matches!(
                        self.t.kind(self.bare(t)),
                        TyKind::Fn(_, _, _, Callable::Plain)
                    ) && self.plain_callable_fit(t, expected)
                    {
                        *val = self.fit_plain_callable(*val, expected, e);
                    } else if self.scoped_callable_view(t, expected) {
                        self.fit_scoped_descriptor(t, *val, e);
                        if let Some(from) = *val
                            && let Ok(Rep::Place(id)) = self.rep(expected)
                        {
                            *val = Some(self.snapshot(from, id, e));
                        }
                    }
                }
                true
            }
            Mode::View | Mode::Take
                if self.kind(e) == NodeKind::Path
                    && matches!(self.t.kind(pt), TyKind::Adt(d, _) if self.p.decls[d.index()].role == Some(Role::StaticFn))
                    && self.named_callee(e).is_some() =>
            {
                let TyKind::Adt(d, _) = *self.t.kind(pt) else {
                    unreachable!("the parameter matched the StaticFn declaration")
                };
                let expected = self.known_rooted(pt, found, roots);
                let generic = self.t.mk(TyKind::Param(0));
                let descriptor = self.t.mk(TyKind::Adt(d, vec![generic]));
                let (actual, value) = self.code_describe(descriptor, e, expected, e);
                self.arg_ty_rooted(pt, actual, e, found, roots);
                *val = value;
                true
            }
            Mode::View | Mode::Take if unary.is_none() => {
                let mut at = match self.place(e) {
                    Ok(Some(at)) => at,
                    Ok(None) => return false,
                    Err(()) => return true,
                };
                let projected = mode == Mode::View
                    && self
                        .payload_argument_at(at, pt, found, false)
                        .map(|payload| {
                            at = payload;
                        })
                        .is_some();
                let ty = at.ty;
                self.flow_expression(e, ty);
                // An anchored result may carry this aggregate's address past the call.
                let lend = anchored && mode == Mode::View && self.anchor_storage(ty);
                if lend
                    || (projected && (self.is_view(ty) || !self.copies(ty)))
                    || (at.place.len > 0
                        && self.is_view(ty)
                        && kind(
                            &self.p.decls,
                            &self.t,
                            self.var(at.place.slot).ty,
                            &self.params,
                        ) != Kind::Scoped)
                {
                    self.use_place(at, Use::View(Hold::CallView(call, i as u32)), e);
                    *val = if matches!(self.rep(ty), Ok(Rep::Place(_))) {
                        self.place_ptr(at, e)
                    } else {
                        self.emit_place(at, e)
                    };
                } else if self.copies(ty) {
                    // A copyable value is copied (OWN-7), unless the call reads its place
                    // directly (`direct_call`); a scalar is read first (OWN-9).
                    self.copy_argument(at, call, e);
                    *val = match self.rep(ty) {
                        Ok(Rep::Place(id))
                            if self.lend_direct_argument(call, at)
                                && mode == Mode::View
                                && !self.is_view(ty)
                                && self.type_kind(ty) == Kind::Plain =>
                        {
                            self.direct_args.push((i, id, e));
                            self.place_ptr(at, e)
                        }
                        _ => self.emit_place(at, e),
                    };
                } else if mode == Mode::Take {
                    let name = self.slot_name(at.place.slot);
                    let message = format!("a moving place is passed as `take {name}`");
                    self.refuse_compared("OWN-7", e, "unmarked", "take", message);
                    return true;
                } else {
                    // A bare place for an unmarked parameter is a view for the call.
                    self.use_place(at, Use::View(Hold::CallView(call, i as u32)), e);
                    *val = self.viewed_place(at, e);
                }
                let t = match self.t.kind(ty) {
                    TyKind::View(x)
                        if mode == Mode::View && !matches!(self.t.kind(pt), TyKind::View(_)) =>
                    {
                        *x
                    }
                    _ => ty,
                };
                if mode == Mode::View && t != ty && self.copies(t) && !lend {
                    *val = self.read_plain_view(t, *val, e);
                }
                self.arg_ty_rooted(pt, t, e, found, roots);
                if t.0 > HOLE.0
                    && let Some(expected) = self.known_rooted(pt, found, roots)
                {
                    if matches!(
                        self.t.kind(self.bare(t)),
                        TyKind::Fn(_, _, _, Callable::Plain)
                    ) && self.plain_callable_fit(t, expected)
                    {
                        *val = self.fit_plain_callable(*val, expected, e);
                    } else if self.scoped_callable_view(t, expected) {
                        self.fit_scoped_descriptor(t, *val, e);
                        if let Some(from) = *val
                            && let Ok(Rep::Place(id)) = self.rep(expected)
                        {
                            *val = Some(self.snapshot(from, id, e));
                        }
                    }
                }
                true
            }
            _ => false,
        }
    }
    /// Find type arguments from one argument type; false when one is found twice
    /// differently (LANG-11). A mismatch elsewhere is the argument's own refusal.
    /// LANG-12: a type argument that lacks a bound its parameter declares is refused at
    /// the argument or result that determined it; `checked` marks those already seen.
    pub(super) fn determined(
        &mut self,
        f: usize,
        found: &[Option<TyId>],
        checked: &mut [bool],
        n: NodeId,
        use_site: NodeId,
    ) {
        let p: &'c Program<'a> = self.p;
        for (i, t) in found.iter().enumerate() {
            let Some(t) = *t else { continue };
            if checked[i] {
                continue;
            }
            checked[i] = true;
            if !self.admit_type(t, use_site) {
                return;
            }
            if crate::foreign::holds_raw_handle(&p.decls, &self.t, t) {
                let message = "a raw handle cannot be a type argument";
                self.refuse("FFI-6", use_site, message);
                return;
            }
            // MEM-29 holds at every call, also for a parameter absent from the result.
            if crate::element::parameter(&p.fns[f].path, i) && self.element_refused(n, t) {
                return;
            }
            if !p.fns[f].generics[i].region && self.type_kind(t) == Kind::Scoped {
                // OWN-19: only a user-declared generic refuses a scoped type argument. A
                // core operation takes one, unless its signature would make the scoped
                // value an element of a collection or a field of a non-scoped type.
                let g = &p.fns[f];
                let core = g.path.package_is("core", "1");
                if !core
                    || g.params
                        .iter()
                        .map(|q| q.ty)
                        .chain([g.result])
                        .any(|ty| contained(&p.decls, &self.t, ty, i as u32, false))
                {
                    let a = self.shown(t);
                    let message = "a type parameter cannot be a scoped type";
                    self.refuse_compared("OWN-19", n, a, "not scoped", message);
                    return;
                }
            }
            if ordered_codec::is_key_of(&p.fns[f].path)
                && let Some(message) = ordered_codec::refusal(&p.decls, &mut self.t, t)
            {
                self.refuse("LANG-12", use_site, message);
                return;
            }
            let g = &p.fns[f].generics[i];
            let missing =
                crate::decls::missing_bounds(&p.decls, &self.t, t, &self.params, g.bounds);
            let path = &p.fns[f].path;
            if missing == 0
                && (path.is_core("bytebuf.append_inline") || path.is_core("bytebuf.view_inline"))
                && self.inline_byte_count(t).is_none()
            {
                self.refuse("LANG-11", n, "byte buffer operation requires Inline[u8, N]");
                return;
            }
            if missing == 0
                && !matches!(self.t.kind(t), TyKind::Array(..))
                && (path.is_core("inline.copy_from_slice")
                    || path.is_core("inline.swap")
                    || (i == 0 && path.is_core("inline.as_list")))
            {
                self.refuse("LANG-11", n, "the operation requires Inline[T, N]");
                return;
            }
            if missing == 0
                && path.is_core("inline.from_bytes")
                && self.inline_byte_count(t).is_none()
            {
                self.refuse(
                    "LANG-11",
                    n,
                    "inline.from_bytes requires an Inline[u8, N] result payload",
                );
                return;
            }
            if missing != 0 {
                self.refuse_call_bound(f, i as u32, t, n, missing);
                return;
            }
        }
    }
    pub(in crate::body) fn unify_part<E: comparison::Reject>(
        &self,
        pt: TyId,
        at: TyId,
        s: &mut [Option<TyId>],
        roots: &[Option<TyId>],
        comparisons: &mut u64,
    ) -> Result<(), E> {
        use comparison::Reason;
        use hirsel_core_resolve::comparison::Component;
        *comparisons += 1;
        if at == ERROR || at == HOLE {
            return Ok(());
        }
        let reject = |reason| E::reject(at, pt, reason);
        match (self.t.kind(pt), self.t.kind(at)) {
            (TyKind::Region(Root::Parameter(i)), _)
                if let Some(root) = roots.get(*i as usize).copied().flatten() =>
            {
                if root != at {
                    return Err(E::reject(at, root, Reason::Type));
                }
            }
            (TyKind::Param(_) | TyKind::Region(Root::Generic(_)), _) if has_hole(&self.t, at) => {}
            (TyKind::Param(i), _) | (TyKind::Region(Root::Generic(i)), TyKind::Region(_)) => {
                match s[*i as usize] {
                    None => s[*i as usize] = Some(at),
                    Some(x) if x != at && x != ERROR => {
                        return Err(E::reject(at, x, Reason::Repeated(*i)));
                    }
                    Some(_) => {}
                }
            }
            (TyKind::Tuple(a), TyKind::Tuple(b)) if a.len() == b.len() => {
                for (i, (&x, &y)) in a.iter().zip(b).enumerate() {
                    self.unify_part::<E>(x, y, s, roots, comparisons)
                        .map_err(|e| e.under(|| Component::TupleField(i as u32)))?;
                }
            }
            (TyKind::Adt(d, a), TyKind::Adt(e, b))
                if (d == e
                    || is_core_prelude(&self.p.decls[d.index()].path, &["SeqSpan"])
                        && is_core_prelude(&self.p.decls[e.index()].path, &["IndexedSpan"]))
                    && a.len() == b.len() =>
            {
                for (i, (&x, &y)) in a.iter().zip(b).enumerate() {
                    self.unify_part::<E>(x, y, s, roots, comparisons)
                        .map_err(|err| {
                            err.under(|| {
                                Component::Argument(
                                    self.p.decls[d.index()].path.0.name.clone(),
                                    i as u32,
                                )
                            })
                        })?;
                }
            }
            (TyKind::Array(a, n), TyKind::Array(b, m)) if n == m => {
                self.unify_part::<E>(*a, *b, s, roots, comparisons)
                    .map_err(|e| e.under(|| Component::ArrayElement))?;
            }
            (TyKind::View(a), TyKind::View(b)) => {
                self.unify_part::<E>(*a, *b, s, roots, comparisons)
                    .map_err(|e| e.under(|| Component::View))?;
            }
            (TyKind::Anchored(a, ar), TyKind::Anchored(b, br)) => {
                self.unify_part::<E>(*a, *b, s, roots, comparisons)
                    .map_err(|e| e.under(|| Component::Anchored))?;
                self.unify_part::<E>(*ar, *br, s, roots, comparisons)
                    .map_err(|e| e.under(|| Component::Anchor))?;
            }
            (_, TyKind::Anchored(b, _))
                if crate::decls::kind(&self.p.decls, &self.t, *b, &self.params) == Kind::Region =>
            {
                self.unify_part::<E>(pt, *b, s, roots, comparisons)
                    .map_err(|e| e.under(|| Component::Anchored))?;
            }
            (TyKind::Fn(a, ar, aw, ak), TyKind::Fn(b, br, bw, bk)) => {
                if !(ak == bk
                    || *ak == Callable::Scoped && *bk == Callable::ScopedView
                    || *bk == Callable::Plain
                        && matches!(
                            ak,
                            Callable::Own
                                | Callable::OwnSend
                                | Callable::Scoped
                                | Callable::ScopedView
                        ))
                {
                    return Err(reject(Reason::Kind));
                }
                if a.len() != b.len() {
                    return Err(reject(Reason::Arity));
                }
                if !bw.fits(*aw) {
                    return Err(reject(Reason::Effect));
                }
                for (i, (&(am, x), &(bm, y))) in a.iter().zip(b).enumerate() {
                    let parameter = || Component::Parameter(i as u32);
                    if am != bm {
                        return Err(reject(Reason::Mode(bm, am)).under(parameter));
                    }
                    self.unify_part::<E>(x, y, s, roots, comparisons)
                        .map_err(|e| e.under(parameter))?;
                }
                self.unify_part::<E>(*ar, *br, s, roots, comparisons)
                    .map_err(|e| e.under(|| Component::Result))?;
            }
            _ if pt == at || pt == ERROR || pt == HOLE => {}
            _ => return Err(reject(Reason::Type)),
        }
        Ok(())
    }

    /// SEM-1/2 numeric operations use the scalar FORM instructions. Wrapping and
    /// checked arithmetic never use an ordinary failing arithmetic instruction.
    pub(super) fn intrinsic(
        &mut self,
        f: usize,
        tys: &[TyId],
        vals: &[Option<ValueId>],
        n: NodeId,
    ) -> Option<ValueId> {
        self.builtin_use(f, n);
        let g = &self.p.fns[f];
        if g.path.0.modules == ["core"] && g.path.0.name == "fail" {
            // `fail(msg)` raises with the message it takes (FORM `raise fail`).
            let Some(string) = self.p.core_decl("String") else {
                self.gap(n, "fail without the prelude's String is not built");
                return None;
            };
            let string = self.t.mk(TyKind::Adt(string, vec![]));
            let id = self.place_row(string, "fail's message without a place is not built", n)?;
            let msg = vals[0]?;
            if !self.live() {
                return None;
            }
            let address = self.address(AddressBase::Value(msg), &[], PlaceTy::Declared(id), n);
            // The message moves into the cause: the raise's cleanup must not clean it too
            // (that cleanup ran its storage's free twice, once here and once with the Causes).
            self.consume(vals[0], n);
            let cleanup = self.fail_to(n);
            self.end(
                Terminator::Raise {
                    cause: hirsel_core_ir::RaiseCause::Fail(address),
                    cleanup,
                },
                Some(n),
            );
            return None;
        }
        if g.path.0.modules == ["char"] {
            return self.char_convert(g.path.0.name == "from_u32", g.result, vals[0]?, n);
        }
        if matches!(g.path.0.modules[0].as_str(), "writer" | "text" | "core") {
            return self.writer_op(f, tys, vals, n);
        }
        if g.path.0.modules == ["seq"] || g.path.0.modules == ["indexed"] {
            if tys.contains(&ERROR) || !self.live() {
                return None;
            }
            return match (g.path.0.modules[0].as_str(), g.path.0.name.as_str()) {
                ("seq", "len") => self.span_parts(vals[0]?, n).map(|p| p.3),
                ("seq", "index_in") => {
                    let result = subst(&mut self.t, g.result, tys);
                    self.seq_index_in(vals[0]?, vals[1]?, tys[0], result, n)
                }
                ("seq", "get") => {
                    let result = subst(&mut self.t, g.result, tys);
                    self.seq_index_get(vals[0]?, vals[1]?, tys[0], result, n)
                }
                (module, "nth" | "get") => {
                    let result = subst(&mut self.t, g.result, tys);
                    self.packed_get(vals[0]?, vals[1]?, tys[0], module == "indexed", result, n)
                }
                _ => {
                    self.gap(n, "this sequence operation is not built");
                    None
                }
            };
        }
        if g.path.0.modules == ["span"] {
            if tys.contains(&ERROR) || !self.live() {
                return None;
            }
            return match g.path.0.name.as_str() {
                "len" => self.span_parts(vals[0]?, n).map(|p| p.3),
                "get" => {
                    let result = subst(&mut self.t, g.result, tys);
                    self.fixed_span_get(vals[0]?, vals[1]?, tys[0], result, n)
                }
                name => {
                    let result = subst(&mut self.t, g.result, tys);
                    self.span_builder_op(name, tys, vals, result, n)
                }
            };
        }
        if tys.contains(&ERROR) {
            return None;
        }
        if let Some(op) = numeric_glue::NumericOp::named(&g.path) {
            return self.numeric_intrinsic(op, f, tys, vals, n);
        }
        let result = subst(&mut self.t, g.result, tys);
        match (g.path.0.modules[0].as_str(), g.path.0.name.as_str()) {
            ("int", "ilog2") => {
                let Some((signed, width)) = int_of(tys[0]) else {
                    self.refuse("SEM-1", n, "int.ilog2 requires an unsigned integer");
                    return None;
                };
                let ir = value_ty(&self.t, tys[0]).ok().flatten()?;
                self.ilog2(tys[0], (signed, width, ir), result, vals[0], n)
            }
            ("int", "mul_wide") => self.mul_wide(vals[0]?, vals[1]?, result, n),
            ("float", "to_bits32" | "to_bits64" | "from_bits32" | "from_bits64") => self
                .numeric_convert(
                    value_ty(&self.t, result).ok().flatten()?,
                    ConvertMode::Reinterpret,
                    vals[0]?,
                    n,
                ),
            ("float", "widen" | "narrow") => self.numeric_convert(
                value_ty(&self.t, result).ok().flatten()?,
                ConvertMode::FloatResize,
                vals[0]?,
                n,
            ),
            _ => {
                self.gap(n, "unknown core numeric intrinsic");
                None
            }
        }
    }
    /// `char.to_u32` widens a char to its code point; `char.from_u32` narrows a u32 to
    /// a char, flagged exactly when it is a Unicode scalar value (FORM #57).
    fn char_convert(
        &mut self,
        from_u32: bool,
        result: TyId,
        operand: ValueId,
        n: NodeId,
    ) -> Option<ValueId> {
        if !from_u32 {
            return self.numeric_convert(Ty::Scalar(Scalar::U32), ConvertMode::Widen, operand, n);
        }
        if !self.live() {
            return None;
        }
        let value = self.value(Ty::Scalar(Scalar::Char));
        let ok = self.value(Ty::Scalar(Scalar::Bool));
        self.inst(
            Inst::Convert {
                result: value,
                flag: Some(ok),
                operand,
                mode: ConvertMode::TryNarrow,
            },
            n,
        );
        let payload = self.t.mk(TyKind::Scalar(Scalar::Char));
        self.numeric_option(result, payload, value, ok, n)
    }
    pub(super) fn numeric_convert(
        &mut self,
        ty: Ty,
        mode: ConvertMode,
        operand: ValueId,
        n: NodeId,
    ) -> Option<ValueId> {
        if !self.live() {
            return None;
        }
        let result = self.value(ty);
        self.inst(
            Inst::Convert {
                result,
                flag: None,
                operand,
                mode,
            },
            n,
        );
        Some(result)
    }
    fn numeric_binary(
        &mut self,
        ty: Ty,
        op: BinaryOp,
        left: ValueId,
        right: ValueId,
        n: NodeId,
    ) -> Option<ValueId> {
        if !self.live() {
            return None;
        }
        let fail = if op.can_fail(ty) {
            self.fail_to(n)
        } else {
            None
        };
        let result = self.value(ty);
        self.inst(
            Inst::Binary {
                result,
                op,
                left,
                right,
                fail,
            },
            n,
        );
        Some(result)
    }
    fn numeric_arith(
        &mut self,
        ty: Ty,
        op: ArithOp,
        left: ValueId,
        right: ValueId,
        n: NodeId,
    ) -> Option<ValueId> {
        if !self.live() {
            return None;
        }
        let result = self.value(ty);
        self.inst(
            Inst::IntArith {
                result,
                flag: None,
                op,
                mode: ArithMode::Wrapping,
                left,
                right,
            },
            n,
        );
        Some(result)
    }
    pub(super) fn numeric_compare(
        &mut self,
        op: CompareOp,
        left: ValueId,
        right: ValueId,
        n: NodeId,
    ) -> ValueId {
        let result = self.value(Ty::Scalar(Scalar::Bool));
        self.inst(
            Inst::Compare {
                result,
                op,
                left,
                right,
            },
            n,
        );
        result
    }
    /// The overflow flag decides which ordinary Option variant is constructed.
    pub(super) fn numeric_option(
        &mut self,
        ty: TyId,
        payload: TyId,
        value: ValueId,
        ok: ValueId,
        n: NodeId,
    ) -> Option<ValueId> {
        let id = self.place_row(
            ty,
            "a checked numeric result without a place is not built",
            n,
        )?;
        let to = self.new_slot(PlaceTy::Declared(id), n);
        let yes = self.new_block(&[]);
        let no = self.new_block(&[]);
        let join = self.new_block(&[]);
        self.numeric_branch(ok, yes, no, n);
        self.start(yes);
        self.inst(
            Inst::SetCase {
                address: to,
                case: 1,
            },
            n,
        );
        let place = self.place_ty(payload, n)?;
        let at = self.address(
            AddressBase::Address(to),
            &[Step::CaseField { case: 1, field: 0 }],
            place,
            n,
        );
        let rep = self.rep_at(payload, n)?;
        self.install(at, rep, Some(value), n);
        self.jump(join, &[], n);
        self.start(no);
        self.inst(
            Inst::SetCase {
                address: to,
                case: 0,
            },
            n,
        );
        self.jump(join, &[], n);
        self.start(join);
        Some(self.pointer(to, n))
    }
    fn mul_wide(&mut self, a: ValueId, b: ValueId, tuple: TyId, n: NodeId) -> Option<ValueId> {
        let ty = Ty::Scalar(Scalar::U64);
        let high = self.numeric_binary(ty, BinaryOp::MulHigh, a, b, n)?;
        let low = self.numeric_arith(ty, ArithOp::Mul, a, b, n)?;
        let place = self.place_ty(tuple, n)?;
        let to = self.new_slot(place, n);
        for (i, value) in [high, low].into_iter().enumerate() {
            let at = self.address(
                AddressBase::Address(to),
                &[Step::Field(i as u32)],
                PlaceTy::Value(ty),
                n,
            );
            self.inst(Inst::Store { address: at, value }, n);
        }
        Some(self.pointer(to, n))
    }
}
