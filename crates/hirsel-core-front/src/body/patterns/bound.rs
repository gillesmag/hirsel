//! `bound bytes` and `bound steps`: the body's value is made in place as the `Ok`
//! payload of the bound's result.
use super::*;

/// Where a `bound` makes its result, found before its body is lowered.
#[derive(Clone, Copy)]
struct BoundPlace {
    to: AddressId,
    /// The case 0 payload place the body is lowered into.
    payload: Option<AddressId>,
    fresh: bool,
}

impl Cx<'_, '_, '_> {
    /// The place a `bound` at `n` makes its `Result[T, error]` in, made before its
    /// body so both exits write it: the bound's own destination unless the body may
    /// `return` (which writes that place), else a new slot; and the case 0 payload place
    /// the body is lowered into. Without a known `T` the body's producer makes it.
    fn bound_place(
        &mut self,
        n: NodeId,
        body: NodeId,
        expected: Option<TyId>,
        error: TyId,
    ) -> Option<BoundPlace> {
        let t = expected.filter(|&t| !self.is_view(t))?;
        if !self.live() {
            return None;
        }
        let result = self.p.core_decl("Result")?;
        let result = self.t.mk(TyKind::Adt(result, vec![t, error]));
        let Ok(Rep::Place(id)) = self.rep(result) else {
            return None;
        };
        let place = PlaceTy::Declared(id);
        let outer = self
            .destination
            .filter(|&(node, to, _)| node == n && self.b.addresses[to.index()].ty == place)
            .filter(|_| !self.may_return(body));
        let (to, fresh) = match outer {
            Some((_, to, fresh)) => (to, fresh),
            None => (self.new_slot(place, n), true),
        };
        let payload = match self.rep(t) {
            Ok(Rep::Place(p)) => {
                Some(self.field_destination(to, &[Step::CaseField { case: 0, field: 0 }], p, n))
            }
            _ => None,
        };
        Some(BoundPlace { to, payload, fresh })
    }
    /// Lower a `bound`'s body `body` into `place`'s payload, or, without one, ask
    /// its producer to make the result (`Wrapping`); also where the good exit makes
    /// the result and the payload place its value already occupies.
    fn bound_body(
        &mut self,
        body: NodeId,
        want: Option<Want>,
        place: Option<BoundPlace>,
        error: TyId,
    ) -> (
        TyId,
        Option<ValueId>,
        Option<(AddressId, Option<AddressId>)>,
    ) {
        if let Some(p) = place {
            let (t, value) = self.expr_into_field(body, want, p.payload, p.fresh);
            return (t, value, Some((p.to, p.payload)));
        }
        let wrapping = self.live().then_some(Wrapping {
            node: body,
            error,
            built: None,
        });
        let outer = std::mem::replace(&mut self.wrapping, wrapping);
        let (t, value) = self.expr(body, want);
        let built = std::mem::replace(&mut self.wrapping, outer).and_then(|w| w.built);
        let into = built.and_then(|(_, to, payload)| {
            let result = self.p.core_decl("Result")?;
            let result = self.t.mk(TyKind::Adt(result, vec![t, error]));
            let made = matches!(self.rep(result), Ok(Rep::Place(id))
                if self.b.addresses[to.index()].ty == PlaceTy::Declared(id));
            (made && value.is_some_and(|v| self.pointer_address(v) == Some(payload)))
                .then_some((to, Some(payload)))
        });
        (t, value, into)
    }
    pub(in crate::body) fn bound_(
        &mut self,
        n: NodeId,
        want: Option<Want>,
    ) -> (TyId, Option<ValueId>) {
        match self.token_text(n) {
            "steps" => return self.step_bound(n, want, false),
            "<=" => return self.step_bound(n, want, true),
            _ => {}
        }
        self.may_admit(n, noalloc::Admits::Operation("opens `bound bytes`"));
        let c = self.kids(n);
        let (size_ty, bytes) = self.expr(c[0], expect(scalar(Scalar::U64)));
        if size_ty == NEVER {
            return (NEVER, None);
        }
        let capacity = self.capacity_ty(n);
        let body_want = want.and_then(|mut w| {
            if w.payload != 0 {
                w.payload -= 1;
                Some(w)
            } else {
                self.result_parts(w.ty)
                    .and_then(|(_, t, e)| (e == Some(capacity)).then_some(t))
                    .and_then(expect)
            }
        });
        let expected = body_want.filter(|w| w.payload == 0).map(|w| w.ty);
        let place = self.bound_place(n, c[1], expected, capacity);
        let mark = self.patterns.scopes.len();
        self.push_frame(None, FrameKind::Block, None);
        let fi = self.frames.len() - 1;
        let was_dead = self.dead;
        let failed = self.new_join();
        let mut yes = None;
        if self.live()
            && let Some(bytes) = bytes
        {
            let admitted = self.value(Ty::Scalar(Scalar::Bool));
            let available = self.value(Ty::Scalar(Scalar::U64));
            self.inst(
                Inst::LimitEnter {
                    admitted,
                    available,
                    bytes,
                },
                n,
            );
            let good = self.new_block(&[]);
            let bad = self.new_block(&[]);
            let ye = self.edge(good, &[]);
            let ne = self.edge(bad, &[]);
            self.end(
                Terminator::Branch {
                    condition: admitted,
                    yes: ye,
                    no: ne,
                },
                Some(n),
            );
            self.start(bad);
            let value = self.capacity_value(Some(bytes), Some(available), n);
            self.exit_edge(fi);
            self.goto(failed, capacity, value, n);
            yes = Some(good);
        } else {
            self.exit_edge(fi);
        }
        if let Some(yes) = yes {
            self.start(yes);
        }
        let owners = self.owner_mark();
        self.patterns.scopes.push(Scope {
            kind: ScopeKind::Bound,
            frame: Some(fi),
            owners: self.owners.len(),
        });
        self.epoch += 1;
        let (t, value, into) = self.bound_body(c[1], body_want, place, capacity);
        let result = match self.p.core_decl("Result") {
            Some(d) => self
                .t
                .mk(TyKind::Adt(d, vec![expected.unwrap_or(t), capacity])),
            None => {
                self.gap(n, "Result is not declared by core");
                ERROR
            }
        };
        self.end_owners(owners, value, false, n);
        self.pattern_scope_exits(mark, n);
        self.patterns.scopes.truncate(mark);
        self.epoch += 1;
        let exit = self.frames[fi].exit;
        self.joins[exit].destination = place.map(|p| p.to);
        let good = self.wrap_case_in(result, 0, expected.unwrap_or(t), value, into, n);
        self.exit_edge(fi);
        self.goto(exit, result, good, n);
        self.dead = false;
        let error = self.land(failed);
        if error.is_some() {
            let into = place.map(|p| (p.to, None));
            let bad = self.wrap_case_in(result, 1, capacity, error, into, n);
            self.goto(exit, result, bad, n);
        }
        self.pop_frame(n);
        let value = self.land(exit);
        self.dead |= was_dead;
        (result, value)
    }
    fn step_bound(
        &mut self,
        n: NodeId,
        want: Option<Want>,
        clamped: bool,
    ) -> (TyId, Option<ValueId>) {
        let c = self.kids(n);
        let (size, steps) = self.expr(c[0], expect(scalar(Scalar::U64)));
        if size == NEVER {
            return (NEVER, None);
        }
        let Some(d) = self.p.core_decl("OutOfTime") else {
            return self.gap_ty(n, "OutOfTime is not declared by core");
        };
        let error = self.t.mk(TyKind::Adt(d, vec![]));
        let body_want = want.and_then(|mut w| {
            if w.payload != 0 {
                w.payload -= 1;
                Some(w)
            } else {
                self.result_parts(w.ty)
                    .and_then(|(_, t, e)| (e == Some(error)).then_some(t))
                    .and_then(expect)
            }
        });
        let expected = body_want.filter(|w| w.payload == 0).map(|w| w.ty);
        let place = self.bound_place(n, c[1], expected, error);
        let mark = self.patterns.scopes.len();
        self.push_frame(None, FrameKind::Block, None);
        let fi = self.frames.len() - 1;
        let was_dead = self.dead;
        let failed = self.new_join();
        let steps = if clamped {
            steps.and_then(|limit| {
                self.runtime_row(RtOp::StepEnterClamped, &[Arg::Value(limit)], n)
                    .map(|[reserved, ..]| reserved)
            })
        } else {
            if let Some(steps) = steps
                && let Some([admitted, site, ..]) =
                    self.runtime_row(RtOp::StepEnter, &[Arg::Value(steps)], n)
            {
                let good = self.new_block(&[]);
                let bad = self.new_block(&[]);
                self.runtime_branch(admitted, good, bad, n);
                self.start(bad);
                let value = self.step_error(error, Some(steps), site, n);
                self.exit_edge(fi);
                self.goto(failed, error, value, n);
                self.start(good);
            }
            steps
        };
        let owners = self.owner_mark();
        self.patterns.scopes.push(Scope {
            kind: ScopeKind::StepBound {
                failed,
                steps,
                error,
            },
            frame: Some(fi),
            owners: self.owners.len(),
        });
        self.epoch += 1;
        self.step_scopes.push((self.frame_level, self.born));
        let (body, value, into) = self.bound_body(c[1], body_want, place, error);
        self.step_scopes.pop();
        let Some(result) = self.p.core_decl("Result") else {
            return self.gap_ty(n, "Result is not declared by core");
        };
        let result = self
            .t
            .mk(TyKind::Adt(result, vec![expected.unwrap_or(body), error]));
        self.end_owners(owners, value, false, n);
        self.pattern_scope_exits(mark, n);
        self.patterns.scopes.truncate(mark);
        self.epoch += 1;
        let exit = self.frames[fi].exit;
        self.joins[exit].destination = place.map(|p| p.to);
        let good = self.wrap_case_in(result, 0, expected.unwrap_or(body), value, into, n);
        self.exit_edge(fi);
        self.goto(exit, result, good, n);
        self.dead = false;
        let failure = self.land(failed);
        if failure.is_some() {
            let into = place.map(|p| (p.to, None));
            let bad = self.wrap_case_in(result, 1, error, failure, into, n);
            self.goto(exit, result, bad, n);
        }
        self.pop_frame(n);
        let value = self.land(exit);
        self.dead |= was_dead;
        (result, value)
    }
    pub(super) fn step_error(
        &mut self,
        error: TyId,
        steps: Option<ValueId>,
        site: ValueId,
        n: NodeId,
    ) -> Option<ValueId> {
        let id = self.place_row(error, "OutOfTime without storage is not built", n)?;
        if !self.live() {
            return None;
        }
        let to = self.new_slot(PlaceTy::Declared(id), n);
        let field = self.address(
            AddressBase::Address(to),
            &[Step::Field(0)],
            PlaceTy::Value(Ty::Scalar(Scalar::U64)),
            n,
        );
        self.install(field, Rep::Scalar(Ty::Scalar(Scalar::U64)), steps, n);
        let word = Ty::Scalar(Scalar::U64);
        let at = self.address(
            AddressBase::Address(to),
            &[Step::Field(1)],
            PlaceTy::Value(word),
            n,
        );
        self.install(at, Rep::Scalar(word), Some(site), n);
        Some(self.pointer(to, n))
    }
}
