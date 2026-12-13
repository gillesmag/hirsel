use super::*;

impl Cx<'_, '_, '_> {
    pub(super) fn statements(&mut self, n: NodeId, want: Option<Want>) -> (TyId, Option<ValueId>) {
        let stmts = self.kids(n);
        let mut diverged = false;
        let lost = stmts.iter().any(|&s| self.kind(s) == NodeKind::Error);
        for (i, &s) in stmts.iter().enumerate() {
            crate::cost_scope!("construct", format!("{:?}", self.kind(s)));
            crate::cost_scope!(
                "construct-state",
                format!(
                    "{:?}/{}",
                    self.kind(s),
                    if self.broken { "gap" } else { "live" }
                )
            );
            self.out.counts.nodes += 1;
            if let Some(statement) = self.anchor(s) {
                self.b.debug.statements.push(statement);
            }
            let last = i + 1 == stmts.len();
            let freezes = self.freezes.len();
            let owners = self.owner_mark();
            match self.kind(s) {
                NodeKind::ExpressionStatement if last => {
                    let r = self.result_expr(self.kids(s)[0], want);
                    self.tail_ty = self.synth_ty;
                    return r;
                }
                NodeKind::ExpressionStatement | NodeKind::Discard => {
                    let (t, _) = self.expr(self.kids(s)[0], None);
                    if self.result_parts(t).is_some_and(|(_, _, e)| e.is_some()) {
                        self.refuse(
                            "LANG-18",
                            self.kids(s)[0],
                            "an unused Result is discarded explicitly with `let _`",
                        );
                        return (ERROR, None);
                    }
                    diverged |= t == NEVER;
                }
                NodeKind::Let | NodeKind::LetMut => diverged |= self.let_(s),
                NodeKind::Assign => diverged |= self.assign(s),
                NodeKind::Error => self.halt(),
                _ => unreachable!("the parser produces only the handled statement kinds"),
            }
            if self.out.resource_refusal.is_some() {
                return (ERROR, None);
            }
            self.unfreeze(freezes, |h| (h != Hold::View(Extent::Temp)).then_some(h));
            self.end_owners(owners, None, true, s);
        }
        let t = if diverged {
            NEVER
        } else if lost {
            ERROR
        } else {
            UNIT
        };
        match want {
            Some(w) if t != NEVER => {
                self.coerce(t, w, n);
                (if w.payload == 0 { w.ty } else { t }, None)
            }
            _ => (t, None),
        }
    }

    fn assign(&mut self, s: NodeId) -> bool {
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
                } else if self.kind(place) == NodeKind::Index {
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
            let address = self.assigned_address(at, place, address);
            if self.descriptor_store(at, v, value, place) {
                self.anchor_store(at, value, v, s);
                self.capture_store(at, t, place);
            }
            if let (Some(address), Ok(r)) = (address, self.rep(at.ty)) {
                let saved = self.save_old(q, at.place.len == 0, address, at.ty, s);
                if saved.is_none() {
                    if at.place.len == 0 && self.var(q).own.is_some() {
                        self.drop_old(q, s);
                    } else if var.avail == Avail::Live {
                        self.drop_at(address, at.ty, s);
                    }
                }
                self.install_typed(address, at.ty, r, v, s);
                if at.place.len == 0 {
                    self.installed(q, s);
                }
                if let Some(Some(saved)) = saved {
                    self.finalize_old(saved, s);
                }
            }
            t == NEVER
        } else {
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
            let address = self.assigned_address(at, place, address);
            if let Some(new) = self.arith(bop, at.ty, old, rv, s)
                && let (Some(address), Ok(rep)) = (address, self.rep(at.ty))
            {
                self.install(address, rep, Some(new), s);
            }
            t == NEVER
        };
        self.unfreeze_at(reserved);
        if at.place.len == 0 {
            self.set(q, Avail::Live, s);
        }
        diverged
    }

    fn assigned_address(
        &mut self,
        at: At,
        place: NodeId,
        address: Option<AddressId>,
    ) -> Option<AddressId> {
        let steps = at.place.start as usize..(at.place.start + at.place.len) as usize;
        let indexed = self.steps[steps]
            .iter()
            .any(|k| matches!(k, PStep::Index { .. }));
        if indexed && address.is_some() && self.live() {
            return self.field_address(at, place).map(|(a, _)| a);
        }
        address
    }
}
