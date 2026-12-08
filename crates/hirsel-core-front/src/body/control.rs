use super::places::MapSkip;
use super::*;
mod limit;
mod statements;

impl<'c, 'a> Cx<'c, 'a, '_> {
    // ---- blocks and control flow
    pub(super) fn block(&mut self, n: NodeId, want: Option<Want>) -> (TyId, Option<ValueId>) {
        self.depth += 1;
        let (scope, freezes) = (self.scope_slots.len(), self.freezes.len());
        let owners = self.owner_mark();
        self.tail_ty = UNIT;
        let outer = self.returned_local;
        if let Some(to) = self.expression_destination(n)
            && let Some(local) = self.returned_local(n)
        {
            self.returned_local = Some((local, to));
        }
        let r = self.statements(n, want);
        self.returned_local = outer;
        let value = std::mem::replace(&mut self.tail_ty, UNIT);
        // MEM-7: a local bound to a Region value ends with this block, and so does
        // every value whose type names it.
        if r.0 != ERROR && self.opened_region_in(r.0, scope).is_some() {
            self.refuse(
                "MEM-7",
                n,
                "a value whose type names a region local cannot leave its block",
            );
        }
        let captured_return = self.fd.body == Some(n) && self.return_descriptor(r.1);
        if !captured_return {
            self.result_place_anchors(scope, n, r.0);
            self.descriptor_scope(scope, r.1, n);
        }
        self.close_scope(scope, freezes, n, value);
        // The tail's temporaries end at the block's exit, before its locals, unless
        // the block's value is one (LANG-6).
        self.end_value_owners(owners, r.1, value, n);
        self.depth -= 1;
        r
    }
    pub(super) fn let_(&mut self, s: NodeId) -> bool {
        let c = self.kids(s);
        let pat = c[0];
        let mut rest = &c[1..];
        let written = rest
            .first()
            .copied()
            .filter(|&n| is_type_node(self.kind(n)));
        let declared = match rest.first() {
            Some(&t) if is_type_node(self.kind(t)) => {
                rest = &rest[1..];
                Some(self.ty(t))
            }
            _ => None,
        };
        let Some((&value, rest)) = rest.split_first() else {
            return self.let_uninit(s, pat, declared);
        };
        if !rest.is_empty()
            || !matches!(self.kind(pat), NodeKind::BindPattern | NodeKind::Wildcard)
            || self.kind(pat) == NodeKind::BindPattern && self.binder(pat).is_none()
        {
            return self.destructure_let(s, pat, value, declared, rest.first().copied());
        }
        let freezes = self.freezes.len();
        let to = self
            .returned_local
            .and_then(|(local, to)| (self.binder(pat) == Some(local)).then_some(to));
        let frame_copies = self.frame_string_copies.len();
        self.frame_string_let(s, pat, value);
        let (t, v) = self.expr_into(value, declared.and_then(expect), to);
        self.frame_string_copies.truncate(frame_copies);
        if self.out.resource_refusal.is_some() {
            return false;
        }
        let ty = declared.unwrap_or(t);
        let kind = self.type_kind(ty);
        let anchors = if kind == Kind::Scoped {
            written.and_then(|n| self.written_anchors(n))
        } else {
            None
        };
        // A let-bound view lasts to the end of its block (OWN-8), and so do the
        // temporaries it reaches (LANG-6).
        if kind == Kind::Scoped {
            self.hold_reached(self.anchor_expression(value));
            let fact = self.anchor_expression(value);
            if anchors.is_none() {
                self.freeze_anchors(fact, self.depth, value);
            }
            let d = self.depth;
            self.unfreeze(freezes, |h| {
                Some(if h == Hold::View(Extent::Temp) {
                    Hold::View(Extent::Block(d))
                } else {
                    h
                })
            });
        }
        self.out.counts.nodes += 1;
        match self.kind(pat) {
            NodeKind::Wildcard => {}
            NodeKind::BindPattern => {
                if let Err(what) = self.rep(ty) {
                    self.gap(pat, what);
                }
                let Some(b) = self.binder(pat) else {
                    self.halt();
                    return t == NEVER;
                };
                let (binding, origin) = if self.kind(s) == NodeKind::LetMut {
                    let address = if let Some(to) = to
                        && let Ok(r @ Rep::Place(id)) = self.rep(ty)
                        && self.b.addresses[to.index()].ty == PlaceTy::Declared(id)
                    {
                        self.install(to, r, v, pat);
                        Some(to)
                    } else {
                        self.slot(ty, v, pat)
                    };
                    (Binding::Slot(address), Origin::LetMut)
                } else {
                    // The binding owns the temporary's place itself.
                    self.consume(v, pat);
                    (Binding::Value(v), Origin::Let)
                };
                self.declare(b, ty, binding, origin, pat);
                if let Binding::Slot(Some(address)) = binding
                    && to.is_none()
                    && self.live()
                    && let Some(lent) = self.frame_binder(b, value)
                {
                    self.begin_frame_list(ty, address, lent, pat);
                }
                self.bind_descriptor(b, v);
                if matches!(kind, Kind::Scoped | Kind::Region) {
                    let mut initial = self.anchor_expression(value);
                    if anchors.is_some() {
                        let captures = self.capture_anchors(v);
                        initial = self.anchors.union(initial, captures);
                    }
                    self.declare_anchors(b, anchors, initial, value, written.unwrap_or(value));
                }
                self.own_binding(b, pat, value, ty, origin);
                self.scope_slots.push(b);
            }
            _ => unreachable!("non-name let patterns use destructure_let"),
        }
        t == NEVER
    }
    /// `let x: T` with no value: an uninit slot (OWN-5), assigned before it is read.
    pub(super) fn let_uninit(&mut self, s: NodeId, pat: NodeId, declared: Option<TyId>) -> bool {
        let Some(ty) = declared else {
            self.refuse("LANG-5", s, "a `let` without a value needs a type");
            return false;
        };
        if !matches!(
            self.kind(pat),
            NodeKind::BindPattern | NodeKind::TakePattern
        ) {
            unreachable!("the parser requires a name pattern for an uninitialized slot");
        }
        if let Err(what) = self.rep(ty) {
            self.gap(pat, what);
        }
        let Some(b) = self.binder(pat) else {
            self.halt();
            return false;
        };
        let origin = if self.kind(s) == NodeKind::LetMut {
            Origin::LetMut
        } else {
            Origin::Let
        };
        let binding = Binding::Slot(self.slot(ty, None, pat));
        self.declare(b, ty, binding, origin, pat);
        if self.type_kind(ty) == Kind::Scoped {
            let written = self
                .kids(s)
                .iter()
                .copied()
                .find(|&n| is_type_node(self.kind(n)));
            let anchors = written.and_then(|n| self.written_anchors(n));
            self.declare_anchors(b, anchors, 0, pat, written.unwrap_or(pat));
        }
        self.set(b, Avail::Uninit, pat);
        self.own(b, pat);
        self.scope_slots.push(b);
        false
    }
    /// A `let mut` slot holding `v`; its address is evaluated once, where it begins.
    pub(super) fn slot(&mut self, ty: TyId, v: Option<ValueId>, n: NodeId) -> Option<AddressId> {
        let r = self.rep_at(ty, n)?;
        if !self.live() {
            return None;
        }
        let place = self.slot_place(ty, n)?;
        let address = self.new_slot(place, n);
        self.install(address, r, v, n);
        Some(address)
    }
    /// The place a slot of `ty` holds; a value carried as nothing has its type's row.
    pub(super) fn slot_place(&mut self, ty: TyId, n: NodeId) -> Option<PlaceTy> {
        let (stored, p) = (self.rep_at(ty, n)?.stored(), self.p);
        stored.or_else(|| self.e.type_row(p, &mut self.t, ty).map(PlaceTy::Declared))
    }
    /// Write `v`, a value carried as `r`, into the fresh place at `address`; an own
    /// value is moved, so nothing cleans `v` afterwards.
    pub(super) fn install(&mut self, address: AddressId, r: Rep, v: Option<ValueId>, n: NodeId) {
        match (r, v) {
            (Rep::Scalar(_), Some(value)) => self.inst(Inst::Store { address, value }, n),
            (Rep::Place(id), Some(from)) if self.live() => self.copy_to(address, from, id, n),
            _ => {}
        }
    }

    /// `q = e` and `q op= e` (OWN-12): `q` is writable (OWN-5), not frozen, and reserved
    /// while `e` is evaluated.
    pub(super) fn assign(&mut self, s: NodeId) -> bool {
        if self.patterns.guard {
            self.refuse("LANG-17", s, "a match guard cannot assign");
            return false;
        }
        let c = self.kids(s);
        let (place, value) = (c[0], c[1]);
        let op = self.token_text(s);
        self.out.counts.uses += 1;
        let at = match self.place(place) {
            Ok(Some(at)) => at,
            Ok(None) => {
                let mut target = place;
                while matches!(
                    self.kind(target),
                    NodeKind::Group | NodeKind::Projection | NodeKind::Index
                ) {
                    target = self.kids(target)[0];
                }
                // A place naming what the resolver could not find is poisoned (PROG-8).
                if self.kind(target) == NodeKind::Path
                    && matches!(self.p.target(self.at, target), Some(Target::Missing))
                {
                    self.halt();
                    return false;
                }
                if self.kind(target) == NodeKind::Ascription {
                    let refusals = self.out.refusals.len();
                    self.expr(target, None);
                    if self.out.refusals.len() != refusals {
                        return false;
                    }
                }
                // Classify an index's base even when it is a temporary, so the
                // LANG-21 operand rule also owns invalid index assignments.
                else if self.kind(place) == NodeKind::Index {
                    let base = self.kids(place)[0];
                    let (mut ty, _) = self.expr(base, None);
                    while let Some(payload) = self.holder_payload(ty) {
                        ty = payload;
                    }
                    let (collection, _) = self.indexed_type(ty);
                    if self.index_element(collection, place).is_err() {
                        return false;
                    }
                }
                self.refuse("OWN-12", place, "assignment requires a writable place");
                return false;
            }
            Err(()) => return false,
        };
        let q = at.place.slot;
        if !self.step_write(q, place) || !self.capture_assignment(q, place) {
            return false;
        }
        let var = self.var(q);
        // OWN-12: a writable place, or a `let` declared without a value while uninit.
        let fresh = var.origin == Origin::Let && var.avail == Avail::Uninit && at.place.len == 0;
        if !(var.origin.writable() || fresh) || at.shared {
            let name = self.slot_name(q);
            self.refuse(
                "OWN-12",
                place,
                format!("this place of `{name}` is not writable"),
            );
            return false;
        }
        // OWN-5: a part of a slot is assigned only while the slot is live.
        if at.place.len > 0 && var.avail != Avail::Live {
            self.need_live(q, place);
            return false;
        }
        self.check_holds(at.place, Act::Write, place);
        let compound = op != "=";
        if compound {
            self.need_live(q, place);
        }
        let reserved = self.freezes.len();
        self.freeze(at.place, Hold::Assign, place);
        let (address, emitted) = match var.binding {
            Binding::Slot(a) if at.place.len == 0 => (a, true),
            _ => match self.field_address(at, place) {
                Some((a, _)) => (Some(a), true),
                None => (None, false),
            },
        };
        if !emitted && self.live() && self.ir_ty(at.ty).is_some() {
            unreachable!("a checked writable place with a built representation has an address");
        }
        let diverged = if !compound {
            let (t, v) = self.expr(value, expect(at.ty));
            if self.descriptor_store(at, v, value, place) {
                self.anchor_store(at, value, v, s);
                self.capture_store(at, t, place);
            }
            if let (Some(address), Ok(r)) = (address, self.rep(at.ty)) {
                // OWN-12: the old value is cleaned when it is live, or maybe with its
                // flag set; then the new one is installed and the flag set (T3.2-T3.4).
                // A part is assigned only while its slot is live (OWN-5), so the old
                // part is live and cleaned alone.
                // A `mut` parameter owns no row here but is always live. An old value
                // whose cleanup runs code is finalized after the install (T3.2).
                let saved = self.save_old(q, at.place.len == 0, address, at.ty, s);
                if saved.is_none() {
                    if at.place.len == 0 && self.var(q).own.is_some() {
                        self.drop_old(q, s);
                    } else if var.avail == Avail::Live {
                        self.drop_at(address, at.ty, s);
                    }
                }
                self.install(address, r, v, s);
                if at.place.len == 0 {
                    self.installed(q, s);
                }
                if let Some(Some(saved)) = saved {
                    self.finalize_old(saved, s);
                }
            }
            t == NEVER
        } else {
            // Compound: resolve once, read the old value, evaluate the right side,
            // compute, install; plain-only, and every type built here is plain.
            self.out.counts.places += 1;
            let bop = op.trim_end_matches('=');
            let old = address
                .filter(|_| self.live())
                .and_then(|a| self.load_at_address(a, at.ty, s));
            let before = self.out.refusals.len();
            let rv = self.second_operand(s, value, at.ty);
            let t = if self.out.refusals.len() > before {
                ERROR
            } else {
                at.ty
            };
            if let Some(new) = self.arith(bop, at.ty, old, rv, s)
                && let (Some(address), Ok(rep)) = (address, self.rep(at.ty))
            {
                self.install(address, rep, Some(new), s);
            }
            t == NEVER
        };
        // The install ends the reservation; the record is the one pushed above, and
        // `e`'s own temporaries after it stay to the statement's end.
        self.unfreeze_at(reserved);
        if at.place.len == 0 {
            self.set(q, Avail::Live, s);
        }
        diverged
    }

    /// An `if` or `while` condition; its temporaries end with it (OWN-8).
    pub(super) fn condition(&mut self, n: NodeId) -> Option<ValueId> {
        let freezes = self.freezes.len();
        let owners = self.owner_mark();
        let (_, cv) = self.expr(n, expect(BOOL));
        self.unfreeze(freezes, |h| (h != Hold::View(Extent::Temp)).then_some(h));
        self.end_owners(owners, None, true, n);
        cv
    }
    pub(super) fn if_(&mut self, n: NodeId, want: Option<Want>) -> (TyId, Option<ValueId>) {
        let c = self.kids(n);
        if self.kind(c[0]) == NodeKind::ConditionLet {
            return self.if_let(n, want);
        }
        let cv = self.condition(c[0]);
        let full = self.is_full_test(cv);
        let join = self.new_result_join();
        let mut no_block = None;
        if self.live()
            && let Some(cv) = cv
        {
            let yes = self.new_block(&[]);
            let no = self.new_block(&[]);
            self.condition_branch(c[0], cv, yes, no);
            self.start(yes);
            no_block = Some(no);
        }
        // The arms join by OWN-16; an arm that leaves contributes nothing.
        let (was_dead, mark) = (self.dead, self.log.len());
        let Some(&other) = c.get(2) else {
            // Without `else` the type is unit (LANG-11).
            let (_, _) = self.true_arm(full, |cx| cx.expr(c[1], expect(UNIT)));
            let yes = self.arm_edge(mark);
            self.goto(join, UNIT, None, c[1]);
            if let Some(no) = no_block {
                self.start(no);
            }
            self.goto(join, UNIT, None, n);
            self.land(join);
            let no = Some((self.diffs.len() as u32, 0));
            self.merge_arms(mark, [yes, no], was_dead, n);
            return (UNIT, None);
        };
        let (yt, yv) = self.true_arm(full, |cx| cx.arm_expr(n, c[1], want));
        let yes = self.arm_edge(mark);
        self.goto(join, yt, yv, c[1]);
        if let Some(no) = no_block {
            self.start(no);
        }
        let other_want = self.arm_want(want, (yt != NEVER).then_some(yt));
        let (ot, ov) = self.arm_expr(n, other, other_want);
        let no = self.arm_edge(mark);
        let ty = if yt == NEVER { ot } else { yt };
        self.goto(join, ty, ov, other);
        let v = self.land(join);
        self.merge_arms(mark, [yes, no], was_dead, n);
        (ty, v)
    }
    /// The state an arm ends in, then back to the state at `mark` for the next arm.
    pub(super) fn arm_edge(&mut self, mark: usize) -> Option<(u32, u32)> {
        let e = (!self.dead).then(|| self.edge_state(mark));
        self.undo(mark);
        self.dead = false;
        e
    }
    pub(super) fn merge_arms(
        &mut self,
        mark: usize,
        arms: [Option<(u32, u32)>; 2],
        was_dead: bool,
        n: NodeId,
    ) {
        let mut edges = std::mem::take(&mut self.edge_buf);
        edges.clear();
        edges.extend(arms.into_iter().flatten());
        self.merge(mark, &edges, n);
        self.edge_buf = edges;
        self.dead |= was_dead;
    }

    pub(super) fn loop_(
        &mut self,
        n: NodeId,
        want: Option<Want>,
        label: Option<String>,
    ) -> (TyId, Option<ValueId>) {
        let (body, limit) = self.bounded(n, self.kids(n));
        self.push_frame(label, FrameKind::Loop, want);
        self.frames.last_mut().unwrap().body = Some(body);
        if self.live() {
            let header = self.new_block(&[]);
            self.jump(header, &[], n);
            self.start(header);
            self.frames.last_mut().unwrap().header = Some(header);
        }
        self.loop_body(body, limit);
        self.complete_iteration(n);
        if let Some(h) = self.frames.last().unwrap().header {
            self.jump(h, &[], body);
        }
        self.back_edge(self.frames.len() - 1, self.close_brace(body));
        let mut f = self.pop_frame(n);
        let v = self.land_frame(&mut f);
        if !f.left {
            return (NEVER, None);
        }
        (f.ty.unwrap_or(UNIT), v)
    }

    pub(super) fn while_(&mut self, n: NodeId, label: Option<String>) -> (TyId, Option<ValueId>) {
        let c = self.kids(n);
        if self.kind(c[0]) == NodeKind::ConditionLet {
            return self.while_let(n, label);
        }
        let (body, limit) = self.bounded(n, &c[1..]);
        let mut condition = c[0];
        while self.kind(condition) == NodeKind::Group {
            condition = self.kids(condition)[0];
        }
        // A true short-circuit conjunction proves its right-hand bound. Keep
        // that fact visible in the emitted loop test, including through groups.
        let condition =
            if self.kind(condition) == NodeKind::Binary && self.token_text(condition) == "&&" {
                let mut bound = self.kids(condition)[1];
                while self.kind(bound) == NodeKind::Group {
                    bound = self.kids(bound)[0];
                }
                (self.kind(bound) == NodeKind::Binary
                    && matches!(self.token_text(bound), "<" | "<=" | ">" | ">="))
                .then_some(condition)
            } else {
                None
            };
        self.push_frame(label, FrameKind::While { condition }, expect(UNIT));
        let mut header = None;
        if self.live() {
            let h = self.new_block(&[]);
            self.jump(h, &[], n);
            self.start(h);
            header = Some(h);
            self.frames.last_mut().unwrap().header = header;
        }
        let cv = self.condition(c[0]);
        // The condition's false edge leaves for the exit (OWN-17).
        self.exit_edge(self.frames.len() - 1);
        let exit = self.frames.last().unwrap().exit;
        if self.live()
            && let Some(cv) = cv
        {
            let body = self.new_block(&[]);
            let out = self.new_block(&[]);
            self.joins[exit].block = Some(out);
            let (ye, ne) = (self.edge(body, &[]), self.edge(out, &[]));
            self.decide(
                Terminator::Branch {
                    condition: cv,
                    yes: ye,
                    no: ne,
                },
                c[0],
            );
            self.start(body);
        }
        self.loop_body(body, limit);
        self.complete_iteration(n);
        if let Some(h) = header {
            self.jump(h, &[], body);
        }
        self.back_edge(self.frames.len() - 1, self.close_brace(body));
        let f = self.pop_frame(n);
        self.land(f.exit);
        (UNIT, None)
    }

    /// SEM-6 / OWN-17: evaluate and freeze the source once. The forward body check
    /// uses the entry state at its head and checks each back edge without a fixpoint.
    pub(super) fn for_(&mut self, n: NodeId, label: Option<String>) -> (TyId, Option<ValueId>) {
        let c = self.kids(n);
        let source = c[1];
        let consuming = self.kind(n) == NodeKind::ForTake;
        let source_owners = self.owner_mark();
        let mut ungrouped = source;
        while self.kind(ungrouped) == NodeKind::Group {
            ungrouped = self.kids(ungrouped)[0];
        }
        let range = self.kind(ungrouped) == NodeKind::Binary
            && matches!(self.token_text(ungrouped), ".." | "..=");
        let freezes = self.freezes.len();
        let mut causes = false;
        let (elem, start, limit, inclusive, sequence) = if range {
            if self.kind(n) == NodeKind::ForTake {
                self.refuse(
                    "LANG-16",
                    source,
                    "only an own List is consumed by iteration",
                );
                return (ERROR, None);
            }
            let (ty, lo, hi) = self.operands(ungrouped, None);
            if ty != ERROR
                && int_of(ty).is_none()
                && self.numeric_family(ty) != Some(&numeric_glue::INTEGERS[..])
            {
                self.refuse(
                    "SEM-6",
                    ungrouped,
                    "a range's endpoints must have one integer type",
                );
                return (ERROR, None);
            }
            (ty, lo, hi, self.token_text(ungrouped) == "..=", None)
        } else {
            let at = match self.place(source) {
                Ok(at) => at,
                Err(()) => return (ERROR, None),
            };
            let (ty, value) = if let Some(at) = at {
                self.out.counts.nodes += 1;
                if consuming {
                    if !matches!(self.t.kind(at.ty), TyKind::Adt(d, _) if matches!(self.p.decls[d.index()].role, Some(Role::List | Role::Map)))
                    {
                        self.refuse(
                            "LANG-16",
                            source,
                            "only an own List or Map is consumed by iteration",
                        );
                        return (ERROR, None);
                    }
                    self.use_place(at, Use::Take, source);
                    let value = self.emit_place(at, source);
                    self.temp(at.ty, value);
                    (at.ty, value)
                } else {
                    self.need_live(at.place.slot, source);
                    self.check_holds(at.place, Act::Read, source);
                    (at.ty, self.place_ptr(at, source))
                }
            } else {
                self.expr(source, None)
            };
            let (inner, _) = self.indexed_type(ty);
            let (elem, count) = match self.t.kind(inner) {
                TyKind::Array(elem, count) => (*elem, Some(*count)),
                TyKind::Adt(d, args)
                    if matches!(
                        self.p.decls[d.index()].role,
                        Some(Role::List | Role::FixedSpan | Role::SeqSpan | Role::IndexedSpan)
                    ) =>
                {
                    (args[0], None)
                }
                TyKind::Adt(d, args) if self.p.decls[d.index()].role == Some(Role::Map) => {
                    let (key, value) = (args[0], args[1]);
                    let (key, value) = if consuming {
                        (key, value)
                    } else {
                        (self.t.mk(TyKind::View(key)), self.t.mk(TyKind::View(value)))
                    };
                    let pair = self.t.mk(TyKind::Tuple(vec![key, value]));
                    (pair, None)
                }
                TyKind::Error => return (ERROR, None),
                TyKind::Adt(d, _) if self.p.decls[d.index()].role == Some(Role::Causes) => {
                    let cause = self
                        .p
                        .core_decl("Cause")
                        .expect("core declares Cause for Causes iteration");
                    causes = true;
                    (self.t.mk(TyKind::Adt(cause, vec![])), None)
                }
                _ => {
                    let message = if matches!(self.t.kind(inner), TyKind::Adt(d, _) if self.p.decls[d.index()].role == Some(Role::String))
                    {
                        "Use string.next_scalar(s, at) to walk a String and carry the returned byte offset to the next iteration"
                    } else {
                        "this source is not iterable"
                    };
                    self.refuse("LANG-16", source, message);
                    return (ERROR, None);
                }
            };
            if consuming
                && (ty != inner
                    || !matches!(self.t.kind(inner), TyKind::Adt(d, _) if matches!(self.p.decls[d.index()].role, Some(Role::List | Role::Map))))
            {
                self.refuse(
                    "LANG-16",
                    source,
                    "only an own List or Map is consumed by iteration",
                );
                return (ERROR, None);
            }
            if !consuming && let Some(at) = at {
                self.freeze(at.place, Hold::View(Extent::Block(self.depth + 1)), source);
            }
            let causes_ty = self.e.handle_ptr(hirsel_core_layout::Handle::Causes);
            let start = if causes {
                value
                    .filter(|_| self.live())
                    .map(|v| self.runtime_handle(v, n))
            } else {
                self.konst(Ty::Scalar(Scalar::U64), 0, n)
            };
            let limit = match count {
                _ if causes => self.konst(causes_ty, 0, n),
                Some(count) => self.konst(Ty::Scalar(Scalar::U64), count, n),
                None if matches!(self.t.kind(inner), TyKind::Adt(d, _) if matches!(self.p.decls[d.index()].role, Some(Role::FixedSpan | Role::SeqSpan | Role::IndexedSpan))) => {
                    value.and_then(|v| self.span_parts(v, n).map(|p| p.3))
                }
                // An own List's len is a typed carrier word (FORM #113); a Map's count is not.
                None => value
                    .filter(|_| self.live())
                    .map(|v| match self.seq_carrier(inner, n) {
                        Some(carrier) => self.carrier_word(v, carrier, SeqWord::Len, n),
                        None => self.read_sequence_word(v, 8, Ty::Scalar(Scalar::U64), n),
                    }),
            };
            (elem, start, limit, false, Some((inner, value)))
        };
        let index_ty = if range { elem } else { scalar(Scalar::U64) };
        let index_ir = if causes {
            Some(self.e.handle_ptr(hirsel_core_layout::Handle::Causes))
        } else {
            self.ir_ty(index_ty)
        };
        let index_slot = if causes {
            start.filter(|_| self.live()).map(|value| {
                let causes_ty = self.e.handle_ptr(hirsel_core_layout::Handle::Causes);
                let slot = self.new_slot(PlaceTy::Value(causes_ty), n);
                self.inst(
                    Inst::Store {
                        address: slot,
                        value,
                    },
                    n,
                );
                slot
            })
        } else {
            self.slot(index_ty, start, n)
        };
        // The source is frozen for the loop. Capture the carrier once; the
        // header's index < limit edge then proves every element access.
        let (list_carrier, list_data) = match sequence {
            Some((collection, Some(header)))
                if self.live() && matches!(self.role_of(collection), Some((Role::List, _))) =>
            {
                match self.seq_carrier(collection, n) {
                    Some(carrier) => {
                        let data = self.carrier_word(header, carrier, SeqWord::Data, n);
                        (Some(carrier), Some(data))
                    }
                    None => (None, None),
                }
            }
            _ => (None, None),
        };
        if consuming
            && let (Some((_, Some(header))), Some(next), Some(end), Some(carrier), Some(data)) =
                (sequence, index_slot, limit, list_carrier, list_data)
            && self.live()
        {
            let zero = self.konst(Ty::Scalar(Scalar::U64), 0, n).unwrap();
            self.set_carrier_word(header, carrier, SeqWord::Len, zero, n);
            self.drain_owner(data, next, end, elem);
        }
        let packed_cursor = match sequence {
            Some((collection, Some(header))) if self.live() => match self.role_of(collection) {
                Some((role @ (Role::FixedSpan | Role::SeqSpan | Role::IndexedSpan), _)) => {
                    self.locator(header, n).and_then(|(blob, at, w)| {
                        let bytes = if role == Role::FixedSpan {
                            w
                        } else {
                            self.packed_add(w, w, n)
                        };
                        let first = self.packed_add(at, bytes, n);
                        self.slot(scalar(Scalar::U64), Some(first), n)
                            .map(|slot| (blob, w, slot))
                    })
                }
                _ => None,
            },
            _ => None,
        };
        self.push_frame(label, FrameKind::While { condition: None }, expect(UNIT));
        let fi = self.frames.len() - 1;
        let mut flow = None;
        if let (true, Some(_), Some(limit), Some(index_ir), Some(index_slot)) =
            (self.live(), start, limit, index_ir, index_slot)
        {
            let head = self.new_block(&[]);
            let body = self.new_block(&[]);
            let advance = self.new_block(&[]);
            let out = self.new_block(&[]);
            self.joins[self.frames[fi].exit].block = Some(out);
            self.frames[fi].header = Some(advance);
            self.jump(head, &[], n);
            self.start(head);
            let rigid = range && self.numeric_family(index_ty).is_some();
            let index = if rigid {
                self.pointer(index_slot, n)
            } else {
                self.read_bits(index_slot, index_ir, n)
            };
            let op = if causes {
                CompareOp::Ne
            } else if inclusive {
                CompareOp::Le
            } else {
                CompareOp::Lt
            };
            let condition = self.range_comparison(rigid, index_ty, op, index, limit, n);
            let yes = self.edge(body, &[]);
            let no = self.edge(out, &[]);
            self.decide(Terminator::Branch { condition, yes, no }, n);
            self.start(body);
            flow = Some((head, advance, out, index, limit, index_ir, index_slot));
        }
        // The empty source reaches the exit without changing any outer slot.
        self.exit_edge(fi);
        let scope = self.scope_slots.len();
        let iteration_holds = self.freezes.len();
        self.depth += 1;
        let value = match (flow, sequence) {
            (
                Some((head, advance, _, index, _, index_ir, index_slot)),
                Some((collection, Some(pointer))),
            ) => {
                if causes {
                    self.runtime_type(elem, n).and_then(|cause_row| {
                        let ret_pt = self.e.pt(Pointee::Place(PlaceTy::Declared(cause_row)));
                        self.runtime_row_with_ret(
                            hirsel_core_ir::RtOp::CauseValue,
                            &[Arg::Value(index)],
                            Some(ret_pt),
                            None,
                            n,
                        )
                        .map(|v| v[0])
                    })
                } else if matches!(self.t.kind(collection), TyKind::Adt(d, _) if self.p.decls[d.index()].role == Some(Role::Map))
                {
                    // A consuming loop steps its index in the body, so a dead
                    // slot steps it here before returning to the head.
                    let skip = if consuming {
                        MapSkip::Step {
                            head,
                            index_slot,
                            index_ir,
                        }
                    } else {
                        MapSkip::Advance(advance)
                    };
                    self.map_pair(pointer, collection, index, elem, skip, n)
                } else if matches!(self.t.kind(collection), TyKind::Adt(d, _) if matches!(self.p.decls[d.index()].role, Some(Role::FixedSpan | Role::SeqSpan | Role::IndexedSpan)))
                {
                    packed_cursor
                        .and_then(|(blob, w, cursor)| {
                            if matches!(self.role_of(collection), Some((Role::FixedSpan, _)))
                                && self.packed_plain_size(elem).is_none()
                            {
                                self.unencoded_element(elem, n);
                                return None;
                            }
                            let off = self.read_bits(cursor, Ty::Scalar(Scalar::U64), n);
                            let el = if elem == UNIT {
                                let place = self.place_ty(elem, n)?;
                                self.new_slot(place, n)
                            } else {
                                self.compact_value_at(blob, off, w, elem, n)?
                            };
                            let next = self.skip(blob, off, w, elem, n)?;
                            self.inst(
                                Inst::Store {
                                    address: cursor,
                                    value: next,
                                },
                                n,
                            );
                            Some(el)
                        })
                        .and_then(|at| self.load_at_address(at, elem, n))
                } else {
                    let place = self.place_ty(collection, n);
                    let element = self.place_ty(elem, n);
                    match (place, element) {
                        (Some(place), Some(element)) => {
                            let at = if let Some(data) = list_data {
                                Some(self.address(
                                    AddressBase::Value(data),
                                    &[Step::Index(index)],
                                    element,
                                    n,
                                ))
                            } else if matches!(self.t.kind(collection), TyKind::Array(..)) {
                                let base = self.address(AddressBase::Value(pointer), &[], place, n);
                                Some(self.address(
                                    AddressBase::Address(base),
                                    &[Step::Field(0), Step::Index(index)],
                                    element,
                                    n,
                                ))
                            } else {
                                let base = self.address(AddressBase::Value(pointer), &[], place, n);
                                self.index_address(base, collection, index, element, n)
                            };
                            at.and_then(|at| self.load_at_address(at, elem, n))
                        }
                        _ => None,
                    }
                }
            }
            (Some((_, _, _, index, _, _, _)), None) => Some(index),
            _ => None,
        };
        if consuming
            && let Some((_, _, _, index, _, index_ir, next_slot)) = flow
            && self.live()
        {
            let one = self.konst(index_ir, 1, n).unwrap();
            let after = self.value(index_ir);
            // The successful loop-head edge proves index < limit.
            self.inst(
                Inst::IntArith {
                    result: after,
                    flag: None,
                    op: hirsel_core_ir::ArithOp::Add,
                    mode: hirsel_core_ir::ArithMode::Wrapping,
                    left: index,
                    right: one,
                },
                n,
            );
            self.inst(
                Inst::Store {
                    address: next_slot,
                    value: after,
                },
                n,
            );
            self.temp(elem, value);
        }
        let anchors = if range || consuming || (!self.anchor_tracked(elem) && self.copies(elem)) {
            0
        } else {
            self.anchor_argument(source)
        };
        self.for_pattern(c[0], elem, value, range || consuming, anchors);
        self.loop_body(c[2], None);
        self.close_scope(scope, iteration_holds, c[2], UNIT);
        self.end_owners(self.frames[fi].owners, None, false, c[2]);
        self.depth -= 1;
        self.back_edge(fi, self.close_brace(c[2]));
        self.complete_iteration(n);
        if let Some((head, advance, out, index, limit, index_ir, index_slot)) = flow
            && !self.broken
        {
            self.jump(advance, &[], c[2]);
            self.start(advance);
            if inclusive {
                // Test the inclusive end before incrementing, so MAX never overflows.
                let increment = self.new_block(&[]);
                let rigid = self.numeric_family(index_ty).is_some();
                let finished =
                    self.range_comparison(rigid, index_ty, CompareOp::Eq, index, limit, n);
                let yes = self.edge(out, &[]);
                let no = self.edge(increment, &[]);
                self.decide(
                    Terminator::Branch {
                        condition: finished,
                        yes,
                        no,
                    },
                    n,
                );
                self.start(increment);
            }
            if consuming {
                self.jump(head, &[], n);
            } else if causes {
                if let Some(value) =
                    self.runtime_row(hirsel_core_ir::RtOp::CauseNext, &[Arg::Value(index)], n)
                {
                    self.inst(
                        Inst::Store {
                            address: index_slot,
                            value: value[0],
                        },
                        n,
                    );
                    self.jump(head, &[], n);
                }
            } else if let Some(family) = self.numeric_family(index_ty) {
                let words = family.iter().map(|&s| (s, 1)).collect();
                let one = self.numeric_site(
                    numeric_glue::NumericOp::Literal,
                    &[],
                    &[],
                    index_ty,
                    words,
                    n,
                );
                let next = self.numeric_site(
                    numeric_glue::NumericOp::Arithmetic(ArithMode::Wrapping, ArithOp::Add),
                    &[index_ty, index_ty],
                    &[Some(index), one],
                    index_ty,
                    vec![],
                    n,
                );
                let rep = self.rep(index_ty).expect("integer range index");
                self.install(index_slot, rep, next, n);
                self.jump(head, &[], n);
            } else {
                let one = self.konst(index_ir, 1, n).unwrap();
                let next = self.value(index_ir);
                // The head bound, and inclusive-end test above, prove this fits.
                self.inst(
                    Inst::IntArith {
                        result: next,
                        flag: None,
                        op: hirsel_core_ir::ArithOp::Add,
                        mode: hirsel_core_ir::ArithMode::Wrapping,
                        left: index,
                        right: one,
                    },
                    n,
                );
                self.inst(
                    Inst::Store {
                        address: index_slot,
                        value: next,
                    },
                    n,
                );
                self.jump(head, &[], n);
            }
        }
        let frame = self.pop_frame(n);
        self.land(frame.exit);
        if consuming {
            self.end_owners(source_owners, None, false, n);
        }
        self.unfreeze(freezes, |_| None);
        (UNIT, None)
    }
    fn load_at_address(&mut self, address: AddressId, ty: TyId, n: NodeId) -> Option<ValueId> {
        match self.rep_at(ty, n)? {
            Rep::None => None,
            Rep::Scalar(t) => {
                let result = self.value(t);
                self.inst(
                    Inst::Read {
                        result,
                        address,
                        mode: ReadMode::Bits,
                    },
                    n,
                );
                Some(result)
            }
            Rep::Place(_) => Some(self.pointer(address, n)),
        }
    }

    pub(super) fn labelled(&mut self, n: NodeId, want: Option<Want>) -> (TyId, Option<ValueId>) {
        let label = Some(self.token_text(n).to_owned());
        let e = self.kids(n)[0];
        match self.kind(e) {
            NodeKind::Loop => self.loop_(e, want, label),
            NodeKind::While => self.while_(e, label),
            NodeKind::For | NodeKind::ForTake => self.for_(e, label),
            NodeKind::Block => {
                self.push_frame(label, FrameKind::Block, want);
                self.frames.last_mut().unwrap().body = Some(e);
                let (t, v) = self.block(e, want);
                let exit = self.frames.last().unwrap().exit;
                let fixed = self.frames.last().unwrap().ty;
                let ty = match fixed {
                    Some(f) if t != NEVER => {
                        self.coerce(t, Want::new(f), e);
                        f
                    }
                    Some(f) => f,
                    None => t,
                };
                self.goto(exit, ty, v, e);
                self.exit_edge(self.frames.len() - 1);
                let mut f = self.pop_frame(n);
                let v = self.land_frame(&mut f);
                if t == NEVER && !f.left {
                    return (NEVER, None);
                }
                (ty, v)
            }
            _ => unreachable!("the parser labels only blocks and loops"),
        }
    }

    pub(super) fn return_(&mut self, n: NodeId) -> (TyId, Option<ValueId>) {
        let w = Want::new(self.fd.result);
        let v = match self.kids(n).first() {
            Some(&e) => self.return_operand(e),
            None => {
                self.coerce(UNIT, w, n);
                None
            }
        };
        self.ret(v, n);
        self.dead = true;
        (NEVER, None)
    }
}
