use super::*;

mod indexes;

impl<'c, 'a> Cx<'c, 'a, '_> {
    pub(super) fn var(&self, s: u32) -> Var {
        self.vars[s as usize].expect("declared slot")
    }
    pub(super) fn declare(
        &mut self,
        b: u32,
        ty: TyId,
        binding: Binding,
        origin: Origin,
        n: NodeId,
    ) {
        crate::cost_scope!("phase", "ownership state");
        self.vars[b as usize] = Some(Var {
            ty,
            binding,
            origin,
            avail: Avail::Uninit,
            at: n,
            born: self.born,
            depth: self.depth,
            frame_level: self.frame_level,
            flagged: false,
            holds: 0,
            own: None,
            anchors: 0,
            mut_anchor: false,
            lent: PoolRange::EMPTY,
        });
        self.born += 1;
        self.set(b, Avail::Live, n);
    }
    pub(super) fn set(&mut self, s: u32, a: Avail, n: NodeId) {
        crate::cost_scope!("phase", "ownership state");
        let v = self.vars[s as usize].as_mut().expect("declared slot");
        if v.avail != a {
            self.epoch += 1;
            self.log.push((
                s,
                v.avail,
                v.at,
                self.descriptors.slots.get(&s).copied(),
                v.anchors,
            ));
            v.avail = a;
            v.at = n;
        }
    }
    pub(super) fn undo(&mut self, mark: usize) {
        crate::cost_scope!("phase", "ownership state");
        while self.log.len() > mark {
            let (s, a, at, descriptor, anchors) = self.log.pop().expect("logged");
            self.epoch += 1;
            let v = self.vars[s as usize].as_mut().expect("declared slot");
            v.avail = a;
            v.at = at;
            self.descriptors.replace_slot(s, descriptor);
            self.replace_slot_anchors(s, anchors);
        }
    }
    pub(super) fn edge_state(&mut self, mark: usize) -> (u32, u32) {
        let start = self.diffs.len() as u32;
        for i in mark..self.log.len() {
            let s = self.log[i].0;
            let (a, at) = (self.var(s).avail, self.var(s).at);
            self.diffs.push((
                s,
                a,
                at,
                self.descriptors.slots.get(&s).copied(),
                self.slot_anchors(s),
            ));
        }
        (start, self.diffs.len() as u32 - start)
    }
    pub(super) fn merge(&mut self, mark: usize, edges: &[(u32, u32)], n: NodeId) {
        crate::cost_scope!("phase", "ownership state");
        self.undo(mark);
        self.dead = edges.is_empty();
        self.merges += 1;
        let m = self.merges;
        let mut touched = std::mem::take(&mut self.touched);
        touched.clear();
        for &(start, len) in edges {
            self.edges_seen += 1;
            let e = self.edges_seen;
            for k in start..start + len {
                let (s, a, at, descriptor, anchors) = self.diffs[k as usize];
                let at = (a != Avail::Live).then_some(at);
                let previous = self.acc[s as usize];
                let descriptor = if previous.merge == m && previous.edge != e {
                    self.union_descriptor(previous.descriptor, descriptor)
                } else {
                    descriptor
                };
                let anchors = if previous.merge == m && previous.edge != e {
                    self.anchors.union(previous.anchors, anchors)
                } else {
                    anchors
                };
                let x = &mut self.acc[s as usize];
                if x.edge == e {
                    continue;
                }
                x.edge = e;
                if x.merge != m {
                    *x = Acc {
                        avail: a,
                        at,
                        count: 1,
                        merge: m,
                        edge: e,
                        descriptor,
                        anchors,
                    };
                    touched.push(s);
                } else {
                    x.avail = join(x.avail, a);
                    x.at = x.at.or(at);
                    x.count += 1;
                    x.descriptor = descriptor;
                    x.anchors = anchors;
                }
            }
        }
        for &s in &touched {
            let x = self.acc[s as usize];
            let (base, base_at) = (self.var(s).avail, self.var(s).at);
            let (a, at) = if (x.count as usize) < edges.len() {
                (
                    join(x.avail, base),
                    x.at.or((base != Avail::Live).then_some(base_at)),
                )
            } else {
                (x.avail, x.at)
            };
            if a == Avail::Maybe {
                self.vars[s as usize].as_mut().unwrap().flagged = true;
            }
            let descriptor = if (x.count as usize) < edges.len() {
                self.union_descriptor(x.descriptor, self.descriptors.slots.get(&s).copied())
            } else {
                x.descriptor
            };
            let anchors = if (x.count as usize) < edges.len() {
                self.anchors.union(x.anchors, self.slot_anchors(s))
            } else {
                x.anchors
            };
            self.set_slot_anchors(s, anchors);
            self.set_slot_descriptor(s, descriptor);
            self.set(s, a, at.unwrap_or(n));
        }
        self.touched = touched;
    }
    pub(super) fn back_edge(&mut self, fi: usize, site: Span) {
        if self.dead {
            return;
        }
        let (mark, born) = (self.frames[fi].mark, self.frames[fi].born);
        self.merges += 1;
        let m = self.merges;
        let end = self.log.len();
        for i in mark..end {
            let (s, entry, _, descriptor, anchors) = self.log[i];
            if self.acc[s as usize].merge == m {
                continue;
            }
            self.acc[s as usize].merge = m;
            let v = self.var(s);
            if v.born < born
                && !self.broken
                && !self
                    .descriptors
                    .same(self.descriptors.slots.get(&s).copied(), descriptor)
            {
                let name = self.slot_name(s);
                self.refuse_at(
                    "OWN-17",
                    site,
                    format!("`{name}` changes its captured places or modes when the loop repeats"),
                );
            }
            if v.born < born
                && !self.broken
                && anchors != v.anchors
                && self.type_kind(v.ty) == Kind::Scoped
                && !self
                    .anchors
                    .same(anchors, self.slot_anchors(s), &self.steps)
            {
                let name = self.slot_name(s);
                self.refuse_at(
                    "OWN-17",
                    site,
                    format!("`{name}` changes its anchor set when the loop repeats; write its anchors on the binding, for example `let mut last: Option[View[String]] in xs = None`"),
                );
            }
            if v.born < born && v.avail != entry {
                let name = self.slot_name(s);
                let cause = Cause {
                    site: self.cause(v.at),
                    role: match v.avail {
                        Avail::Moved | Avail::Maybe => CausalRole::MovedHere,
                        Avail::Uninit => CausalRole::DeclaredHere,
                        Avail::Live => CausalRole::ConflictsHere,
                    },
                };
                self.refuse_from(
                    "OWN-17",
                    site,
                    vec![cause],
                    format!("`{name}` is not in its loop-entry state when the loop repeats"),
                );
            }
        }
    }
    pub(super) fn exit_edge(&mut self, fi: usize) {
        if !self.dead {
            let (start, len) = self.edge_state(self.frames[fi].mark);
            self.exits.push((fi, start, len));
        }
    }
    pub(super) fn merge_exits(&mut self, fi: usize, n: NodeId) {
        let from = self.frames[fi].exits;
        let mut edges = std::mem::take(&mut self.edge_buf);
        edges.clear();
        edges.extend(
            self.exits[from..]
                .iter()
                .filter(|e| e.0 == fi)
                .map(|e| (e.1, e.2)),
        );
        self.exits.truncate(from);
        let mark = self.frames[fi].mark;
        self.merge(mark, &edges, n);
        self.edge_buf = edges;
    }

    pub(super) fn need_live(&mut self, s: u32, n: NodeId) {
        self.refuse_unavailable_slot(s, n);
    }
    pub(super) fn check_holds(&mut self, p: Place, act: Act, n: NodeId) -> bool {
        self.check_holds_at(p, act, self.span(n))
    }
    pub(super) fn check_holds_at(&mut self, p: Place, act: Act, site: Span) -> bool {
        self.check_holds_skipping(p, act, site, |_, _| false)
    }
    pub(super) fn check_holds_skipping(
        &mut self,
        p: Place,
        act: Act,
        site: Span,
        skip: impl Fn(usize, Freeze) -> bool,
    ) -> bool {
        crate::cost_scope!("phase", "ownership state");
        if matches!(act, Act::Write) {
            self.capture_write(p.slot, site);
        }
        if self.var(p.slot).holds == 0 {
            return true;
        }
        for i in (0..self.freezes.len()).rev() {
            let f = self.freezes[i];
            if skip(i, f) {
                continue;
            }
            if overlap(&self.steps, f.place, p)
                && let Some(rule) = breaks(f.hold, act)
            {
                let name = self.shown_place(f.place);
                let (why, role) = match f.hold {
                    Hold::View(_) | Hold::Released => ("is viewed", CausalRole::ViewedHere),
                    Hold::CallView(..) => (
                        "is viewed by an argument of this call",
                        CausalRole::ViewedHere,
                    ),
                    Hold::CallMut(..) => ("is lent `mut` to this call", CausalRole::LentMutHere),
                    Hold::Assign => ("is reserved by an assignment", CausalRole::ReservedHere),
                    Hold::Lent(_) => (
                        "is lent `mut` to a pattern binding",
                        CausalRole::LentMutHere,
                    ),
                };
                let cause = Cause {
                    site: self.cause(f.site),
                    role,
                };
                self.refuse_from(rule, site, vec![cause], format!("`{name}` {why}"));
                return false;
            }
        }
        true
    }
    fn shown_place(&mut self, place: Place) -> String {
        use std::fmt::Write;

        let mut text = self.slot_name(place.slot).to_owned();
        let mut ty = self.var(place.slot).ty;
        for at in place.start..place.start + place.len {
            while let TyKind::View(inner) | TyKind::Anchored(inner, _) = self.t.kind(ty) {
                ty = *inner;
            }
            match self.steps[at as usize] {
                PStep::Field(i) => {
                    if let TyKind::Adt(d, _) = self.t.kind(ty)
                        && let DeclBody::Record(fields) = &self.p.decls[d.index()].body
                    {
                        write!(text, ".{}", fields[i as usize].name).unwrap();
                    } else {
                        write!(text, ".{i}").unwrap();
                    }
                    let field = self.field_ty(ty, i).expect("checked field");
                    ty = self.linked(field);
                }
                PStep::Payload => {
                    let TyKind::Adt(_, args) = self.t.kind(ty) else {
                        unreachable!("a payload step follows a holder");
                    };
                    ty = args[0];
                }
                PStep::Column(i) => {
                    let (name, column) = self.column_shown(ty, i);
                    write!(text, ".{name}").unwrap();
                    ty = column;
                }
                PStep::Index {
                    collection, index, ..
                } => {
                    let span = self.span(index);
                    let written = &self.item.source_text()[span.start as usize..span.end as usize];
                    write!(text, "[{written}]").unwrap();
                    ty = match self.t.kind(collection) {
                        TyKind::Array(elem, _) => *elem,
                        TyKind::Adt(_, args) => args[0],
                        _ => unreachable!("an index step follows a collection"),
                    };
                }
                PStep::Case(case, i) => {
                    let TyKind::Adt(d, args) = self.t.kind(ty).clone() else {
                        unreachable!("a case step follows a variant");
                    };
                    let DeclBody::Variant(cases) = &self.p.decls[d.index()].body else {
                        unreachable!("a case step follows a variant");
                    };
                    let case = &cases[case as usize];
                    let field = &case.fields[i as usize];
                    if case.labelled {
                        write!(text, ".{}.{}", case.name, field.name).unwrap();
                    } else {
                        write!(text, ".{}.{i}", case.name).unwrap();
                    }
                    let field = subst(&mut self.t, field.ty, &args);
                    ty = self.linked(field);
                }
            }
        }
        text
    }

    pub(super) fn unfreeze_at(&mut self, i: usize) {
        let x = self.freezes.remove(i);
        self.vars[x.place.slot as usize].as_mut().unwrap().holds -= 1;
    }
    pub(super) fn holding_freeze(&self, test: impl Fn(&Freeze) -> bool) -> Option<Freeze> {
        self.freezes
            .iter()
            .find(|f| f.hold != Hold::Released && test(f))
            .copied()
    }
    pub(super) fn freeze(&mut self, place: Place, hold: Hold, site: NodeId) {
        self.freeze_storage(place, hold, site, false);
    }
    pub(super) fn freeze_storage(&mut self, place: Place, hold: Hold, site: NodeId, storage: bool) {
        self.refreeze(Freeze {
            place,
            hold,
            site,
            storage,
        });
    }
    pub(super) fn refreeze(&mut self, f: Freeze) {
        crate::cost_scope!("phase", "ownership state");
        let var = self.vars[f.place.slot as usize].as_mut().unwrap();
        var.holds += 1;
        let lent = var.lent;
        self.freezes.push(f);
        if f.hold != Hold::Assign {
            for i in lent.start..lent.start + lent.len {
                let place = self.unalias(f.place, self.patterns.loans[i as usize].0);
                self.refreeze(Freeze { place, ..f });
            }
        }
    }
    pub(super) fn unalias(&mut self, place: Place, lent: Place) -> Place {
        let start = self.steps.len() as u32;
        self.steps
            .extend_from_within(lent.start as usize..(lent.start + lent.len) as usize);
        self.steps
            .extend_from_within(place.start as usize..(place.start + place.len) as usize);
        Place {
            slot: lent.slot,
            start,
            len: lent.len + place.len,
        }
    }
    pub(super) fn unfreeze(&mut self, from: usize, f: impl Fn(Hold) -> Option<Hold>) {
        crate::cost_scope!("phase", "ownership state");
        let mut w = from;
        for r in from..self.freezes.len() {
            let mut x = self.freezes[r];
            match f(x.hold) {
                Some(h) => {
                    x.hold = h;
                    self.freezes[w] = x;
                    w += 1;
                }
                None => self.vars[x.place.slot as usize].as_mut().unwrap().holds -= 1,
            }
        }
        self.freezes.truncate(w);
    }

    pub(super) fn place(&mut self, n: NodeId) -> Result<Option<At>, ()> {
        if self.resolved_operand.is_some_and(|(source, _)| source == n) {
            let (_, at) = self.resolved_operand.take().unwrap();
            self.anchors.place = Some((n, at));
            return Ok(Some(at));
        }
        let result = match self.kind(n) {
            NodeKind::Group => self.place(self.kids(n)[0]),
            NodeKind::Ascription => {
                let [value, written] = self.kids(n) else {
                    unreachable!("an ascription has an operand and a type");
                };
                let ty = self.ty(*written);
                if ty == ERROR {
                    return Err(());
                }
                if let Some(at) = self.place(*value)? {
                    if at.ty == ty {
                        Ok(Some(at))
                    } else {
                        self.resolved_operand = Some((*value, at));
                        Ok(None)
                    }
                } else {
                    Ok(None)
                }
            }
            NodeKind::Path => {
                let resolved = self.resolved(n);
                let Some(u) = resolved.filter(|u| u.target != Target::Missing) else {
                    self.halt();
                    return Err(());
                };
                let Target::Binder(b) = u.target else {
                    return Ok(None);
                };
                self.capture_slot(b, n);
                let var = match self.vars[b as usize] {
                    Some(var) => var,
                    None if self.broken => return Err(()),
                    None => {
                        unreachable!("a resolved place binder is declared before a checked use")
                    }
                };
                self.out.counts.places += 1;
                let start = self.steps.len() as u32;
                let mut at = At {
                    place: Place {
                        slot: b,
                        start,
                        len: 0,
                    },
                    ty: var.ty,
                    shared: false,
                };
                let item = self.item;
                for token in u.projections.start..u.projections.end {
                    if item.tree.tokens[token as usize].kind == TokenKind::Ident {
                        self.field(&mut at, hirsel_core_syntax::TokenId(token), n)?;
                    }
                }
                Ok(Some(at))
            }
            NodeKind::Projection => {
                let Some(mut at) = self.place(self.kids(n)[0])? else {
                    return Ok(None);
                };
                self.field(&mut at, self.item.tree.node(n).token.unwrap(), n)?;
                Ok(Some(at))
            }
            NodeKind::Index => {
                let c = self.kids(n);
                let Some(mut at) = self.place(c[0])? else {
                    return Ok(None);
                };
                while let Some(payload) = self.holder_payload(at.ty) {
                    at = self
                        .payload_place_at(at, payload, true)
                        .expect("a holder has its immediate payload");
                }
                let (collection, viewed) = self.indexed_type(at.ty);
                let elem = self.index_element(collection, n)?;
                let value = self.index_operand(c[1]);
                let (s, l) = (at.place.start as usize, at.place.len as usize);
                if s + l != self.steps.len() {
                    self.steps.extend_from_within(s..s + l);
                    at.place.start = (self.steps.len() - l) as u32;
                }
                self.steps.push(PStep::Index {
                    collection,
                    value,
                    index: c[1],
                });
                at.place.len += 1;
                at.shared |= viewed
                    || matches!(self.t.kind(collection), TyKind::Adt(d, _) if self.p.decls[d.index()].role == Some(Role::FixedSpan));
                at.ty = if viewed && !self.copies(elem) {
                    self.t.mk(TyKind::View(elem))
                } else {
                    elem
                };
                Ok(Some(at))
            }
            _ => Ok(None),
        };
        if let Ok(Some(at)) = result {
            self.anchors.place = Some((n, at));
        }
        result
    }
    pub(super) fn require_visible_fields(&mut self, d: DeclId, n: NodeId) -> Result<(), ()> {
        let decl = &self.p.decls[d.index()];
        if !self.p.fields_visible(self.at, decl) {
            self.refuse("PROG-2", n, decl.representation_refusal());
            return Err(());
        }
        Ok(())
    }

    fn field(
        &mut self,
        at: &mut At,
        token: hirsel_core_syntax::TokenId,
        n: NodeId,
    ) -> Result<(), ()> {
        let name = self.item.tree.token_text(self.item.text, token);
        let (inner, view) = match self.t.kind(at.ty) {
            TyKind::View(x) => (*x, true),
            _ => (at.ty, false),
        };
        if let TyKind::Adt(d, args) = self.t.kind(inner).clone()
            && let Some(role @ (Role::Box | Role::Rc | Role::Arc | Role::Shared)) =
                self.p.decls[d.index()].role
        {
            let shared = view || role != Role::Box;
            self.steps.push(PStep::Payload);
            at.place.len += 1;
            at.shared |= shared;
            at.ty = if shared {
                self.t.mk(TyKind::View(args[0]))
            } else {
                args[0]
            };
            return self.field(at, token, n);
        }
        if let Some(found) = self.column_field(at, inner, view, name, n) {
            return found;
        }
        let (inner, root) = match self.t.kind(inner) {
            TyKind::Anchored(x, root) => (*x, Some(*root)),
            _ => (inner, None),
        };
        let mut stable = false;
        let found = match self.t.kind(inner).clone() {
            TyKind::Adt(d, args) => {
                let decl = &self.p.decls[d.index()];
                if !self.p.fields_visible(self.at, decl) {
                    let mut r = refusal("PROG-2", self.cause(n), decl.representation_refusal());
                    let member = self.item.token_span(token);
                    let before = &self.item.tree.tokens[..token.0 as usize];
                    let mut significant = before.iter().rev().filter(|t| !t.kind.is_trivia());
                    if let (Some(dot), Some(receiver)) = (significant.next(), significant.next())
                        && decl.opaque
                        && dot.kind == TokenKind::Dot
                    {
                        r.detail = Some(Box::new(RefusalDetail::OpaqueField {
                            receiver_type: decl.path.clone(),
                            receiver: Span {
                                start: r.primary.span.start,
                                end: receiver.span.end - self.item.file_offset,
                            },
                            member,
                        }));
                    }
                    self.push_field_refusal(r, at, name);
                    return Err(());
                }
                stable = decl.repr == Repr::Region;
                match &decl.body {
                    DeclBody::Record(fs) => fs.iter().position(|f| f.name == name).map(|i| {
                        let ft = subst(&mut self.t, fs[i].ty, &args);
                        match root {
                            Some(r) if stable => (i, reroot(&mut self.t, ft, Root::Enclosing, r)),
                            _ => (i, ft),
                        }
                    }),
                    _ => None,
                }
            }
            TyKind::Tuple(xs) => name
                .parse::<usize>()
                .ok()
                .and_then(|i| xs.get(i).map(|&x| (i, x))),
            _ => None,
        };
        let Some((i, ft)) = found else {
            if inner != ERROR {
                let mut refusal = refusal(
                    "LANG-9",
                    self.cause(n),
                    format!("this type has no field `{name}`"),
                );
                if let TyKind::Adt(d, _) = self.t.kind(inner) {
                    let decl = &self.p.decls[d.index()];
                    refusal = refusal.with_unresolved(
                        name,
                        self.item.token_span(token),
                        NameScope::Field(decl.path.clone()),
                    );
                }
                self.push_field_refusal(refusal, at, name);
            }
            return Err(());
        };
        let ft = self.linked(ft);
        self.steps.push(PStep::Field(i as u32));
        at.place.len += 1;
        at.shared |= view || stable;
        at.ty = if view && !self.copies(ft) && !matches!(self.t.kind(ft), TyKind::View(_)) {
            self.t.mk(TyKind::View(ft))
        } else {
            ft
        };
        Ok(())
    }
    pub(super) fn copies(&self, ty: TyId) -> bool {
        if ty.0 <= HOLE.0 {
            return true;
        }
        if let Some(facts) = self.closed_type_facts.get(ty.0 as usize)
            && let Some(kind) = facts.kind(self.p, ty)
        {
            return match kind {
                Kind::Plain | Kind::Region => true,
                Kind::Own | Kind::Resource | Kind::Counted | Kind::Generic => false,
                Kind::Scoped => *facts
                    .scoped_copies
                    .get_or_init(|| copyable(&self.p.decls, &self.p.types, ty, &[])),
            };
        }
        let Some((kind, copies)) = self.kind_cache.get(&ty) else {
            return copyable(&self.p.decls, &self.t, ty, &self.params);
        };
        match kind {
            Kind::Plain | Kind::Region => true,
            Kind::Own | Kind::Resource | Kind::Counted | Kind::Generic => false,
            Kind::Scoped => {
                if let Some(value) = copies.get() {
                    return value;
                }
                let value = copyable(&self.p.decls, &self.t, ty, &self.params);
                copies.set(Some(value));
                value
            }
        }
    }

    pub(super) fn use_place(&mut self, at: At, how: Use, n: NodeId) {
        crate::cost_scope!("phase", "ownership state");
        let s = at.place.slot;
        if !self.capture_move(s, how, at.ty, n) {
            return;
        }
        let v = self.var(s);
        let name = self.slot_name(s);
        if self.patterns.guard
            && (matches!(how, Use::Take | Use::Mut(_))
                || matches!(how, Use::Value) && !self.copies(at.ty))
        {
            self.refuse("LANG-17", n, "a match guard cannot move or lend mut");
            return;
        }
        if v.origin == Origin::PatternView && matches!(how, Use::Take) {
            self.refuse("OWN-15", n, "this pattern binding views the scrutinee");
            return;
        }
        match how {
            Use::Value | Use::Take => {
                let copy = match how {
                    Use::Value => self.copies(at.ty),
                    _ => {
                        (self.region_handle(at.ty) && !v.mut_anchor)
                            || at.place.len > 0 && self.copies(at.ty)
                    }
                };
                if copy {
                    self.need_live(s, n);
                    self.check_read_holds(at.place, true, n);
                    return;
                }
                if at.place.len > 0 {
                    let part = self.shown_place(at.place);
                    let message = format!(
                        "`{part}` is part of a slot, and only a whole slot is moved: copy it with `clone({part})`, view it, or use `replace` or a whole destructure"
                    );
                    self.refuse("OWN-14", n, message);
                    return;
                }
                match v.origin {
                    Origin::ViewParam => {
                        let message = format!("`{name}` is a view parameter");
                        let mut r = refusal("OWN-7", self.cause(n), message)
                            .with_comparison("view", "take");
                        r.causal.push(Cause::declared(self.declared_at(s)));
                        self.push_refusal(r);
                        return;
                    }
                    Origin::MutParam => {
                        let cause = self.declared_at(s);
                        self.refuse_from(
                            "OWN-11",
                            self.span(n),
                            vec![Cause::declared(cause)],
                            format!("`{name}` is a `mut` parameter"),
                        );
                        return;
                    }
                    _ => {}
                }
                self.need_live(s, n);
                if self.check_holds(at.place, Act::Write, n) {
                    self.set(s, Avail::Moved, n);
                    self.moved(s, n);
                }
            }
            Use::View(hold) => {
                self.need_live(s, n);
                if self.check_read_holds(at.place, matches!(hold, Hold::CallView(..)), n) {
                    let storage = self.plain_anchor_storage(at.ty);
                    self.freeze_storage(at.place, hold, n, storage);
                }
            }
            Use::Mut(hold) => {
                if !self.step_write(s, n) {
                    return;
                }
                if !v.origin.writable() {
                    let cause = self.declared_at(s);
                    self.refuse_from_detail(
                        "OWN-5",
                        self.span(n),
                        vec![Cause::declared(cause)],
                        RefusalDetail::UnwritablePlace {
                            place: name.to_owned(),
                        },
                        format!("`{name}` is not writable"),
                    );
                    return;
                }
                self.need_live(s, n);
                if self.check_holds(at.place, Act::Write, n) {
                    let storage = self.plain_anchor_storage(at.ty);
                    self.freeze_storage(at.place, hold, n, storage);
                }
            }
        }
    }
    pub(super) fn field_address(&mut self, at: At, n: NodeId) -> Option<(AddressId, Rep)> {
        let var = self.var(at.place.slot);
        let mut at_block = false;
        let mut address = match (var.binding, self.rep(var.ty)) {
            (Binding::Value(Some(v)), Ok(r)) => {
                let id = r.pointee()?;
                at_block = var.origin == Origin::MutParam && self.e.by_block(id);
                self.address(AddressBase::Value(v), &[], PlaceTy::Declared(id), n)
            }
            (Binding::Slot(Some(a)), _) => a,
            _ => return None,
        };
        let mut ty = var.ty;
        for k in at.place.start..at.place.start + at.place.len {
            match self.steps[k as usize] {
                PStep::Field(i) if self.compact_adt(ty).is_some() => {
                    let header = self.pointer(address, n);
                    (address, ty) = self.compact_field(header, ty, None, i, n)?;
                }
                PStep::Field(i) => {
                    if let Ok(Rep::Place(id)) = self.rep(ty)
                        && self.e.by_block(id)
                        && !std::mem::take(&mut at_block)
                    {
                        address = self.fields_of(AddressBase::Address(address), id, n);
                    }
                    ty = self.field_ty(ty, i)?;
                    let place = self.place_ty(ty, n)?;
                    address =
                        self.address(AddressBase::Address(address), &[Step::Field(i)], place, n);
                }
                PStep::Index {
                    collection, value, ..
                } => {
                    let value = value?;
                    ty = match self.t.kind(collection) {
                        TyKind::Array(elem, _) => *elem,
                        TyKind::Adt(_, args) => args[0],
                        _ => unreachable!("Element is verified on arrays and collections"),
                    };
                    let place = self.place_ty(ty, n)?;
                    address = self.index_address(address, collection, value, place, n)?;
                }
                PStep::Payload => {
                    let holder = match self.t.kind(ty) {
                        TyKind::View(x) => *x,
                        _ => ty,
                    };
                    let TyKind::Adt(_, args) = self.t.kind(holder) else {
                        unreachable!("a payload step follows a Box, Rc or Arc")
                    };
                    ty = args[0];
                    let place = self.place_ty(ty, n)?;
                    address = self.address(
                        AddressBase::Address(address),
                        &[Step::Field(0), Step::Deref],
                        place,
                        n,
                    );
                }
                PStep::Column(k) => {
                    let header = self.pointer(address, n);
                    let (_, list) = self.column_shown(ty, k);
                    let TyKind::Adt(_, args) = self.t.kind(self.bare(ty)).clone() else {
                        unreachable!("a column step follows a Columns")
                    };
                    address = self.column_list(args[0], k, header, list, n)?;
                    ty = list;
                }
                PStep::Case(..) => unreachable!("a pattern's payload place is not emitted"),
            }
            address = self.root_place(address, ty, n);
        }
        Some((address, self.rep_at(ty, n)?))
    }
    pub(super) fn read_bits(&mut self, address: AddressId, t: Ty, n: NodeId) -> ValueId {
        self.read_mode_word(address, t, ReadMode::Bits, n)
    }
    pub(super) fn read_mode_word(
        &mut self,
        address: AddressId,
        t: Ty,
        mode: ReadMode,
        n: NodeId,
    ) -> ValueId {
        let result = self.value(t);
        self.inst(
            Inst::Read {
                result,
                address,
                mode,
            },
            n,
        );
        result
    }
    pub(super) fn borrowed_index(&self, at: At) -> bool {
        !self.copies(at.ty)
            && self.steps[at.place.start as usize..(at.place.start + at.place.len) as usize]
                .iter()
                .any(|s| matches!(s, PStep::Index { .. }))
    }
    pub(super) fn indexed_type(&self, mut ty: TyId) -> (TyId, bool) {
        let mut viewed = false;
        while let TyKind::View(inner) | TyKind::Anchored(inner, _) = self.t.kind(ty) {
            ty = *inner;
            viewed = true;
        }
        (ty, viewed)
    }
    pub(super) fn index_address(
        &mut self,
        base: AddressId,
        collection: TyId,
        index: ValueId,
        element: PlaceTy,
        n: NodeId,
    ) -> Option<AddressId> {
        if !self.live() {
            return None;
        }
        if let TyKind::Adt(d, args) = self.t.kind(collection)
            && self.p.decls[d.index()].role == Some(Role::FixedSpan)
        {
            let elem = args[0];
            let header = self.pointer(base, n);
            return self.fixed_span_element(header, elem, index, true, 1, n);
        }
        match self.t.kind(collection) {
            TyKind::Array(..) => Some(self.address(
                AddressBase::Address(base),
                &[Step::Field(0), Step::Element(index)],
                element,
                n,
            )),
            TyKind::Adt(d, _) if self.p.decls[d.index()].role == Some(Role::List) => {
                let header = self.pointer(base, n);
                let carrier = self.seq_carrier(collection, n)?;
                let len = self.carrier_word(header, carrier, SeqWord::Len, n);
                let condition = self.value(Ty::Scalar(Scalar::Bool));
                self.inst(
                    Inst::Compare {
                        result: condition,
                        op: CompareOp::Lt,
                        left: index,
                        right: len,
                    },
                    n,
                );
                let yes = self.new_block(&[]);
                let no = self.new_block(&[]);
                let ye = self.edge(yes, &[]);
                let ne = self.edge(no, &[]);
                self.end(
                    Terminator::Branch {
                        condition,
                        yes: ye,
                        no: ne,
                    },
                    Some(n),
                );
                self.start(no);
                let cleanup = self.fail_to(n);
                self.end(
                    Terminator::Raise {
                        cause: hirsel_core_ir::RaiseCause::Bounds,
                        cleanup,
                    },
                    Some(n),
                );
                self.start(yes);
                Some(self.carrier_deref_index(header, carrier, index, element, n))
            }
            _ => None,
        }
    }
    pub(super) fn map_pair(
        &mut self,
        header: ValueId,
        collection: TyId,
        index: ValueId,
        pair: TyId,
        skip: MapSkip,
        n: NodeId,
    ) -> Option<ValueId> {
        let entry = self.map_entry_at(header, collection, index, n)?;
        let address = self.address(
            AddressBase::Address(entry),
            &[Step::Field(0)],
            PlaceTy::Value(Ty::Scalar(Scalar::U64)),
            n,
        );
        let meta = self.read_bits(address, Ty::Scalar(Scalar::U64), n);
        let zero = self.konst(Ty::Scalar(Scalar::U64), 0, n)?;
        let condition = self.value(Ty::Scalar(Scalar::Bool));
        self.inst(
            Inst::Compare {
                result: condition,
                op: CompareOp::Ne,
                left: meta,
                right: zero,
            },
            n,
        );
        let live = self.new_block(&[]);
        let yes = self.edge(live, &[]);
        match skip {
            MapSkip::Advance(advance) => {
                let no = self.edge(advance, &[]);
                self.end(Terminator::Branch { condition, yes, no }, Some(n));
            }
            MapSkip::Step {
                head,
                index_slot,
                index_ir,
            } => {
                let dead = self.new_block(&[]);
                let no = self.edge(dead, &[]);
                self.end(Terminator::Branch { condition, yes, no }, Some(n));
                self.start(dead);
                let step = self.konst(index_ir, 1, n)?;
                let after = self.value(index_ir);
                self.inst(
                    Inst::IntArith {
                        result: after,
                        flag: None,
                        op: ArithOp::Add,
                        mode: ArithMode::Wrapping,
                        left: index,
                        right: step,
                    },
                    n,
                );
                self.inst(
                    Inst::Store {
                        address: index_slot,
                        value: after,
                    },
                    n,
                );
                self.jump(head, &[], n);
            }
        }
        self.start(live);
        if matches!(skip, MapSkip::Step { .. }) {
            return self.map_take_entry(header, collection, entry, pair, n);
        }
        let place = self.place_ty(pair, n)?;
        let to = self.new_slot(place, n);
        let TyKind::Tuple(views) = self.t.kind(pair).clone() else {
            self.gap(n, "a map pair that is not a tuple is not built");
            return None;
        };
        for (i, field) in [1, 2].into_iter().enumerate() {
            let elem = match self.t.kind(views[i]) {
                TyKind::View(x) => *x,
                _ => views[i],
            };
            let stored = self.rep_at(elem, n)?.stored();
            let Some(stored) = stored else {
                continue;
            };
            let address = self.address(
                AddressBase::Address(entry),
                &[Step::Field(field)],
                stored,
                n,
            );
            let pointer = self.pointer(address, n);
            let field = self.address(
                AddressBase::Address(to),
                &[Step::Field(i as u32)],
                stored,
                n,
            );
            self.install_view(field, elem, pointer, n)?;
        }
        Some(self.pointer(to, n))
    }

    fn map_take_entry(
        &mut self,
        header: ValueId,
        collection: TyId,
        entry: AddressId,
        result: TyId,
        n: NodeId,
    ) -> Option<ValueId> {
        let TyKind::Adt(_, args) = self.t.kind(collection).clone() else {
            self.gap(n, "a map that is not a declared type is not built");
            return None;
        };
        self.map_take_entry_values(header, entry, result, args[0], args[1], n)
    }

    pub(super) fn list_carrier(&mut self, item: TyId, n: NodeId) -> Option<TypeId> {
        let list = self.list_ty(item, n)?;
        self.seq_carrier(list, n)
    }
    pub(super) fn seq_carrier(&mut self, ty: TyId, n: NodeId) -> Option<TypeId> {
        if !matches!(self.role_of(ty), Some((Role::List | Role::String, _))) {
            return None;
        }
        match self.rep(self.bare(ty)) {
            Ok(Rep::Place(id)) => Some(id),
            Ok(_) => None,
            Err(what) => {
                self.gap(n, what);
                None
            }
        }
    }
    pub(super) fn read_sequence_word(
        &mut self,
        header: ValueId,
        offset: u64,
        ty: Ty,
        n: NodeId,
    ) -> ValueId {
        self.sequence_word_mode(header, offset, ty, ReadMode::Bits, n)
    }
    pub(super) fn take_sequence_data(&mut self, header: ValueId, ty: Ty, n: NodeId) -> ValueId {
        self.sequence_word_mode(header, 0, ty, ReadMode::Take, n)
    }
    fn sequence_word_mode(
        &mut self,
        header: ValueId,
        offset: u64,
        ty: Ty,
        mode: ReadMode,
        n: NodeId,
    ) -> ValueId {
        if let Some(address) = self.word_at(AddressBase::Value(header), &[], offset, ty, n) {
            let result = self.value(ty);
            self.inst(
                Inst::Read {
                    result,
                    address,
                    mode,
                },
                n,
            );
            return result;
        }
        self.value(ty)
    }
    pub(super) fn field_ty(&mut self, ty: TyId, i: u32) -> Option<TyId> {
        match self.t.kind(self.bare(ty)).clone() {
            TyKind::Adt(d, args) => match &self.p.decls[d.index()].body {
                DeclBody::Record(fs) => Some(subst(&mut self.t, fs[i as usize].ty, &args)),
                _ => None,
            },
            TyKind::Tuple(xs) => Some(xs[i as usize]),
            _ => None,
        }
    }
    pub(super) fn place_ty(&mut self, ty: TyId, n: NodeId) -> Option<PlaceTy> {
        match self.rep(ty) {
            Ok(Rep::None) if ty == UNIT => self
                .e
                .type_row(self.p, &mut self.t, ty)
                .map(PlaceTy::Declared),
            Ok(r) => r.stored(),
            Err(what) => {
                self.gap(n, what);
                None
            }
        }
    }

    pub(super) fn array(&mut self, n: NodeId, want: Option<Want>) -> (TyId, Option<ValueId>) {
        let children = self.kids(n);
        let repeat = self.kind(n) == NodeKind::RepeatArray;
        let expected = want.and_then(|w| match self.t.kind(w.ty) {
            TyKind::Array(elem, count) => Some((w.ty, *elem, *count)),
            _ => None,
        });
        let count = if repeat {
            let Some(Num::Int(count)) = self.fold(children[1], Scalar::U64, true) else {
                return (ERROR, None);
            };
            count as u64
        } else {
            children.len() as u64
        };
        if let Some((_, _, required)) = expected
            && count != required
        {
            let elements = |k: u64| crate::decls::counted(k as usize, "element");
            let message = "the array length differs from its expected type";
            self.refuse_compared("LANG-11", n, elements(count), elements(required), message);
            return (ERROR, None);
        }
        let complete = expected.filter(|(ty, _, _)| !has_hole(&self.t, *ty));
        if children.is_empty() && complete.is_none() {
            self.refuse("LANG-11", n, "an empty array needs an expected type");
            return (ERROR, None);
        }
        let parts = self.array_parts.len();
        let element_hint = expected.map(|(_, elem, _)| elem);
        let mut elem = element_hint.filter(|ty| !has_hole(&self.t, *ty));
        let mut result = complete.map(|(ty, _, _)| ty);
        let mut to = None;
        let can_place = self.expression_destination(n).is_none() || !self.may_return(n);
        for (i, &child) in children[..if repeat { 1 } else { children.len() }]
            .iter()
            .enumerate()
        {
            let field = if !repeat
                && can_place
                && self.live()
                && let Some((array, elem, _)) = complete
                && let Ok(Rep::Place(field_ty)) = self.rep(elem)
                && let Some(place) = self.place_ty(array, n)
                && let Some(index) = self.konst(Ty::Scalar(Scalar::U64), i as u64, child)
            {
                let array_slot = *to.get_or_insert_with(|| self.result_slot(place, n));
                Some(self.field_destination(
                    array_slot,
                    &[Step::Field(0), Step::Element(index)],
                    field_ty,
                    child,
                ))
            } else {
                None
            };
            let fresh = self.expression_destination(n).is_none();
            let (ty, value) = self.expr_into_field(
                child,
                if expected.is_some() {
                    elem.or(element_hint).and_then(expect)
                } else {
                    None
                },
                field,
                fresh,
            );
            if ty == ERROR {
                self.array_parts.truncate(parts);
                return (ERROR, None);
            }
            if expected.is_none()
                && let Some(elem) = elem
            {
                self.coerce(ty, Want::new(elem), child);
            }
            let elem = *elem.get_or_insert(ty);
            if i == 0 && self.type_kind(elem) == Kind::Scoped {
                let shown = self.shown(elem);
                self.refuse_compared(
                    "OWN-19",
                    child,
                    shown,
                    "not scoped",
                    "a scoped value is not a collection element",
                );
                return (ERROR, None);
            }
            let array = *result.get_or_insert_with(|| self.t.mk(TyKind::Array(elem, count)));
            if repeat && self.type_kind(elem) != Kind::Plain {
                self.refuse("SEM-9", child, "a repeated array element must be plain");
            }
            if to.is_none() {
                to = self.place_ty(array, n).filter(|_| self.live()).map(|p| {
                    if can_place {
                        self.result_slot(p, n)
                    } else {
                        self.new_slot(p, n)
                    }
                });
            }
            if let (Some(to), Some(place), Ok(rep)) = (to, self.place_ty(elem, n), self.rep(elem)) {
                if repeat {
                    let _ = self.repeat_array(to, array, rep, value, count, n);
                } else {
                    let address = match field {
                        Some(address) => address,
                        None => {
                            let Some(index) = self.konst(Ty::Scalar(Scalar::U64), i as u64, child)
                            else {
                                continue;
                            };
                            self.address(
                                AddressBase::Address(to),
                                &[Step::Field(0), Step::Element(index)],
                                place,
                                child,
                            )
                        }
                    };
                    self.install(address, rep, value, child);
                    if let Some(value) = value
                        && self.drop_id(elem).is_some()
                        && self.live()
                    {
                        let held = match rep {
                            Rep::Place(_) => self.pointer(address, child),
                            _ => value,
                        };
                        self.temp(elem, Some(held));
                        self.array_parts.push(held);
                    }
                }
            }
        }
        let ty = result.unwrap_or_else(|| self.t.mk(TyKind::Array(elem.unwrap(), count)));
        if to.is_none()
            && let Some(place) = self.place_ty(ty, n)
            && self.live()
        {
            to = Some(self.result_slot(place, n));
        }
        let value = to.filter(|_| self.live()).map(|a| self.pointer(a, n));
        for i in parts..self.array_parts.len() {
            self.consume(Some(self.array_parts[i]), n);
        }
        self.array_parts.truncate(parts);
        self.temp(ty, value);
        (ty, value)
    }
    fn repeat_array(
        &mut self,
        to: AddressId,
        array: TyId,
        rep: Rep,
        value: Option<ValueId>,
        count: u64,
        n: NodeId,
    ) -> Option<()> {
        if !self.live() || count == 0 {
            return Some(());
        }
        let place = rep.stored()?;
        let stored = self.list_storage_static(array);
        if stored == Some(false) {
            return Some(());
        }
        let bytes = self.layout_size(array, true, n)?;
        self.charge_work(hirsel_core_ids::work_steps::table::COPY, bytes, n)?;
        let zero = self.u64k(0, n)?;
        let len = self.u64k(count, n)?;
        let one = self.u64k(1, n)?;
        let head = self.new_block(&[Ty::Scalar(Scalar::U64)]);
        let body = self.new_block(&[]);
        let out = self.new_block(&[]);
        if stored.is_none() {
            let size = self.layout_size(array, false, n)?;
            let empty = self.list_compare(CompareOp::Eq, size, zero, n);
            let fill = self.new_block(&[]);
            self.branch(empty, out, fill, n);
            self.start(fill);
        }
        self.jump(head, &[zero], n);
        self.start(head);
        let index = self.b.blocks[head.index()]
            .params
            .get(&self.b.pools.values)
            .unwrap()[0];
        let condition = self.list_compare(CompareOp::Lt, index, len, n);
        self.branch(condition, body, out, n);
        self.start(body);
        let address = self.address(
            AddressBase::Address(to),
            &[Step::Field(0), Step::Element(index)],
            place,
            n,
        );
        self.install(address, rep, value, n);
        let (next, _) = self.list_arith(ArithOp::Add, ArithMode::Wrapping, index, one, n);
        self.jump(head, &[next], n);
        self.start(out);
        Some(())
    }
    pub(super) fn place_ptr(&mut self, at: At, n: NodeId) -> Option<ValueId> {
        let value = self.place_ptr_inner(at, n);
        self.read_descriptor(at, value, n);
        value
    }
    fn place_ptr_inner(&mut self, at: At, n: NodeId) -> Option<ValueId> {
        if !self.live() {
            return None;
        }
        let a = if at.place.len > 0 {
            self.field_address(at, n)?.0
        } else {
            let var = self.var(at.place.slot);
            match var.binding {
                Binding::Value(_) if var.origin == Origin::MutParam => {
                    self.gap(n, "a finalizer's resource lent whole");
                    return None;
                }
                Binding::Value(v) => return v,
                Binding::Slot(a) => a?,
            }
        };
        Some(self.pointer(a, n))
    }
    pub(super) fn emit_place(&mut self, at: At, n: NodeId) -> Option<ValueId> {
        let value = self.emit_place_inner(at, n);
        self.read_descriptor(at, value, n);
        value
    }
    fn emit_place_inner(&mut self, at: At, n: NodeId) -> Option<ValueId> {
        if at.place.len > 0 {
            if !self.live() {
                return None;
            }
            return match self.field_address(at, n)? {
                (address, r @ Rep::Scalar(_)) => {
                    let ty = r.ty(self.e).unwrap();
                    Some(self.read_bits(address, ty, n))
                }
                (address, Rep::Place(_))
                    if matches!(self.t.kind(at.ty), TyKind::View(_))
                        && self.type_kind(self.var(at.place.slot).ty) != Kind::Scoped =>
                {
                    Some(self.pointer(address, n))
                }
                (address, Rep::Place(id))
                    if matches!(self.t.kind(at.ty), TyKind::View(_))
                        || !matches!(
                            self.var(at.place.slot).origin,
                            Origin::Let | Origin::LetMut | Origin::TakeParam
                        ) =>
                {
                    let p = self.pointer(address, n);
                    Some(self.lent_snapshot(p, id, n))
                }
                (address, Rep::Place(id)) => {
                    let p = self.pointer(address, n);
                    Some(self.snapshot(p, id, n))
                }
                (_, Rep::None) => None,
            };
        }
        let var = self.var(at.place.slot);
        match var.binding {
            Binding::Value(v) => v,
            Binding::Slot(a) => {
                let Some(address) = a else {
                    return None;
                };
                let r = self.rep_at(var.ty, n)?;
                if !self.live() {
                    return None;
                }
                let t = match r {
                    Rep::None => return None,
                    Rep::Scalar(t) => t,
                    Rep::Place(id) => {
                        let p = self.pointer(address, n);
                        let ty = var.ty;
                        return Some(if self.lends(ty, id) {
                            self.lent_snapshot(p, id, n)
                        } else {
                            self.snapshot(p, id, n)
                        });
                    }
                };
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
        }
    }
}

impl<'c, 'a> Cx<'c, 'a, '_> {
    pub(super) fn holder_payload(&self, ty: TyId) -> Option<TyId> {
        match self.t.kind(self.bare(ty)) {
            TyKind::Adt(d, args)
                if matches!(
                    self.p.decls[d.index()].role,
                    Some(Role::Box | Role::Rc | Role::Arc | Role::Shared)
                ) =>
            {
                Some(args[0])
            }
            _ => None,
        }
    }
    fn payload_read_matches(&self, actual: TyId, expected: TyId) -> bool {
        let expected = match self.t.kind(expected) {
            TyKind::View(t) => *t,
            _ => expected,
        };
        actual == expected
            || crate::decls::stable_parameter(&self.p.decls, &self.t, actual, expected)
    }
    pub(super) fn payload_argument_at(
        &mut self,
        at: At,
        parameter: TyId,
        found: &[Option<TyId>],
        mutable: bool,
    ) -> Option<At> {
        if let Some(expected) = self.known(parameter, found) {
            return if mutable {
                self.payload_mut_at(at, expected)
            } else {
                self.payload_view_at(at, expected)
            };
        }
        if mutable && self.is_view(parameter) {
            return None;
        }
        let expected = self.bare(parameter);
        if matches!(self.t.kind(expected), TyKind::Param(_) | TyKind::Hole)
            || self.holder_payload(expected).is_some()
        {
            return None;
        }
        let mut payload = at.ty;
        loop {
            payload = self.holder_payload(payload)?;
            let fits = match (self.t.kind(self.bare(payload)), self.t.kind(expected)) {
                (TyKind::Adt(a, _), TyKind::Adt(b, _)) => a == b,
                (TyKind::Tuple(a), TyKind::Tuple(b)) => a.len() == b.len(),
                (TyKind::Array(_, a), TyKind::Array(_, b)) => a == b,
                (TyKind::Scalar(a), TyKind::Scalar(b)) => a == b,
                (TyKind::Unit, TyKind::Unit) => true,
                _ => false,
            };
            if fits {
                break;
            }
        }
        let mut at = self.payload_place_at(at, payload, mutable)?;
        if self.is_view(parameter) {
            at.ty = self.t.mk(TyKind::View(payload));
        }
        Some(at)
    }
    pub(super) fn payload_view_at(&mut self, at: At, expected: TyId) -> Option<At> {
        self.payload_place_at(at, expected, false)
    }
    pub(super) fn payload_mut_at(&mut self, at: At, expected: TyId) -> Option<At> {
        if self.is_view(expected) {
            return None;
        }
        self.payload_place_at(at, expected, true)
    }
    fn payload_place_at(&mut self, mut at: At, expected: TyId, mutable: bool) -> Option<At> {
        if self.payload_read_matches(at.ty, expected) {
            return None;
        }
        let saved = self.steps.len();
        let (start, len) = (at.place.start as usize, at.place.len as usize);
        if start + len != saved {
            self.steps.extend_from_within(start..start + len);
            at.place.start = (self.steps.len() - len) as u32;
        }
        loop {
            let TyKind::Adt(d, args) = self.t.kind(self.bare(at.ty)) else {
                break;
            };
            if !matches!(
                self.p.decls[d.index()].role,
                Some(Role::Box | Role::Rc | Role::Arc | Role::Shared)
            ) {
                break;
            }
            let payload = args[0];
            self.steps.push(PStep::Payload);
            at.place.len += 1;
            at.shared |=
                !mutable || self.is_view(at.ty) || self.p.decls[d.index()].role != Some(Role::Box);
            at.ty = payload;
            if self.payload_read_matches(payload, expected) {
                if self.is_view(expected) {
                    at.ty = expected;
                }
                return Some(at);
            }
        }
        self.steps.truncate(saved);
        None
    }
    pub(super) fn payload_view_value(
        &mut self,
        ty: TyId,
        value: Option<ValueId>,
        expected: TyId,
        n: NodeId,
    ) -> Option<(TyId, Option<ValueId>)> {
        let mut current = ty;
        let mut levels = 0;
        while !self.payload_read_matches(current, expected) {
            let TyKind::Adt(d, args) = self.t.kind(self.bare(current)) else {
                return None;
            };
            if !matches!(
                self.p.decls[d.index()].role,
                Some(Role::Box | Role::Rc | Role::Arc | Role::Shared)
            ) {
                return None;
            }
            current = args[0];
            levels += 1;
        }
        if levels == 0 {
            return None;
        }
        let mut result = value;
        let mut current = ty;
        for _ in 0..levels {
            let TyKind::Adt(_, args) = self.t.kind(self.bare(current)) else {
                unreachable!("levels counts the nominal wrappers above")
            };
            let payload = args[0];
            result = (|| {
                if !self.live() {
                    return None;
                }
                let pointer = result?;
                let place = self.place_ty(current, n)?;
                let element = self.place_ty(payload, n)?;
                let from = self.address(AddressBase::Value(pointer), &[], place, n);
                let to = self.address(
                    AddressBase::Address(from),
                    &[Step::Field(0), Step::Deref],
                    element,
                    n,
                );
                match self.rep_at(payload, n)? {
                    Rep::None => None,
                    Rep::Scalar(ty) => Some(self.read_bits(to, ty, n)),
                    Rep::Place(_) => Some(self.pointer(to, n)),
                }
            })();
            current = payload;
        }
        Some((
            if self.is_view(expected) {
                expected
            } else {
                if self.copies(current) {
                    current
                } else {
                    self.t.mk(TyKind::View(current))
                }
            },
            result,
        ))
    }
}

#[derive(Clone, Copy)]
pub(super) enum MapSkip {
    Advance(BlockId),
    Step {
        head: BlockId,
        index_slot: AddressId,
        index_ir: Ty,
    },
}
