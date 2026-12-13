use super::*;

impl Cx<'_, '_, '_> {
    pub(in crate::body) fn try_(
        &mut self,
        n: NodeId,
        want: Option<Want>,
    ) -> (TyId, Option<ValueId>) {
        if self.fd.drop_of.is_some() {
            let end = self.span(n).end;
            let at = Span {
                start: end - 1,
                end,
            };
            self.refuse_at("FAIL-11", at, "a finalizer has no `?` of its own");
            return (ERROR, None);
        }
        let outer = self.result_parts(self.fd.result);
        let operand = self.kids(n)[0];
        let mapper = self.kids(n).get(1).copied();
        let hint = want.map(|mut w| {
            w.payload += 1;
            w.view = false;
            w
        });
        let subject = self.subject(operand, SubjectUse::Consume, hint);
        if subject.ty == ERROR || subject.ty == NEVER {
            if self.open_result.is_some() {
                self.carry_open_try(n, operand);
            }
            return (subject.ty, None);
        }
        if subject.viewed
            && has_bounds(&self.p.decls, &self.t, subject.ty, &self.params) & crate::decls::PLAIN
                == 0
        {
            self.refuse(
                "LANG-18",
                n,
                "`?` cannot consume a view of a moving or scoped value",
            );
            return (ERROR, None);
        }
        let Some((d, success, error)) = self.result_parts(subject.ty) else {
            let a = self.shown(subject.ty);
            self.refuse_compared(
                "LANG-18",
                n,
                a,
                "Result or Option",
                "`?` consumes a Result or Option",
            );
            return (ERROR, None);
        };
        let mapped = match (mapper, outer) {
            (None, _) => None,
            (Some(_), Some((_, _, Some(f)))) => Some(f),
            (Some(_), _) => {
                let b = self.shown(self.fd.result);
                let message = "`?=>` needs an enclosing function returning a Result";
                self.refuse_compared("LANG-18", n, b, "Result", message);
                return (ERROR, None);
            }
        };
        if mapped.is_none() {
            let Some((od, _, oe)) = outer else {
                self.refuse(
                    "LANG-18",
                    n,
                    "`?` needs an enclosing function returning the same Result or Option",
                );
                return (ERROR, None);
            };
            if d != od || error != oe {
                let (a, b) = (self.shown(subject.ty), self.shown(self.fd.result));
                let capacity_only = d == od
                    && oe.is_some_and(|capacity| {
                        matches!(self.t.kind(capacity), TyKind::Adt(d, _)
                            if is_core_prelude(&self.p.decls[d.index()].path, &["Capacity"]))
                            && error.is_some_and(|e| {
                                matches!(self.t.kind(e), TyKind::Tuple(fields)
                                    if fields.len() == 2 && fields[0] == capacity)
                            })
                    });
                let message = if capacity_only {
                    "`?` propagates only the identical error type, or Option to Option; use `?=> |(c, _)| c` to propagate the Capacity"
                } else {
                    "`?` propagates only the identical error type, or Option to Option"
                };
                self.refuse_compared("LANG-18", n, a, b, message);
                return (success, None);
            }
        }
        let (ok_case, err_case) = if error.is_some() { (0, 1) } else { (1, 0) };
        if subject.place.is_none() {
            self.consume(subject.value, n);
        }
        let no = self.live().then(|| self.new_block(&[]));
        if let (Some(value), Ok(Rep::Place(id))) = (subject.value, self.rep(subject.ty))
            && self.live()
        {
            let a = self.fields_of(AddressBase::Value(value), id, n);
            let tag = self.value(Ty::Scalar(Scalar::U32));
            self.inst(
                Inst::Case {
                    result: tag,
                    address: a,
                },
                n,
            );
            let compare = self.cur.unwrap();
            self.pattern_compare(
                Some(tag),
                Ty::Scalar(Scalar::U32),
                u64::from(err_case),
                CompareOp::Eq,
                no,
                n,
            );
            if mapper.is_some()
                && let Terminator::Branch { yes, .. } = self.b.terminators[compare.index()]
            {
                self.b.edges[yes.index()].cold = true;
            }
        }
        let error_value = if let Some(e) = error {
            self.pattern_at(subject, Some(err_case), 0, e, n).value
        } else {
            None
        };
        if let (Some(m), Some(f)) = (mapper, mapped) {
            let e = error.unwrap_or(UNIT);
            let (was_dead, mark, holds, owners) = (
                self.dead,
                self.log.len(),
                self.freezes.len(),
                self.owner_mark(),
            );
            let (t, v) = if self.kind(m) == NodeKind::Arm {
                self.mapper_arm(m, e, error_value, f)
            } else if self.mapper_takes_payload(m, f) {
                self.apply_mapper(n, m, e, error_value, f)
            } else {
                self.temp(e, error_value);
                let destination = self.destination.take();
                let (t, v) = self.expr(m, expect(f));
                self.destination = destination;
                self.end_value_owners(owners, v, t, m);
                (t, v)
            };
            self.consume(v, n);
            if t != ERROR && t != NEVER {
                let value = self.wrap_case(self.fd.result, 1, f, v, n);
                if !self.anchor_tracked(f) {
                    self.anchors.last = 0;
                }
                self.ret(value, n);
            } else if t == ERROR {
                self.halt();
            }
            self.undo(mark);
            self.unfreeze(holds, |_| None);
            self.owners.truncate(owners);
            self.dead = was_dead;
        } else {
            let value = self.wrap_case(
                self.fd.result,
                err_case,
                error.unwrap_or(UNIT),
                error_value,
                n,
            );
            self.anchors.last = match error {
                Some(e) if self.anchor_tracked(e) => {
                    let subject = self.anchor_expression(operand);
                    self.anchors
                        .project(subject, anchors::Component::Case(err_case, 0))
                }
                _ => 0,
            };
            self.ret(value, n);
        }
        if let Some(no) = no {
            self.start(no);
        }
        let success_subject = self.pattern_at(subject, Some(ok_case), 0, success, n);
        let value = success_subject.value;
        if success_subject.anchors != 0 {
            self.anchors.expressions.insert(n, success_subject.anchors);
        }
        self.temp(success, value);
        (success, value)
    }

    fn mapper_takes_payload(&mut self, n: NodeId, expected: TyId) -> bool {
        if self.kind(n) != NodeKind::Path {
            return false;
        }
        let Some(resolved) = self.resolved(n) else {
            return false;
        };
        match resolved.target {
            Target::ContextualConstructor { name, .. } => {
                let TyKind::Adt(d, _) = self.t.kind(self.bare(expected)) else {
                    return true;
                };
                let text = self.p.index.symbols.text(name);
                !matches!(&self.p.decls[d.index()].body, DeclBody::Variant(cases)
                    if cases.iter().any(|case| case.name == text && case.fields.is_empty()))
            }
            Target::Definition(id) if self.p.by_definition[id.0 as usize].is_some() => true,
            Target::Binder(slot) if resolved.projections.is_empty() => self.vars[slot as usize]
                .is_some_and(|var| matches!(self.t.kind(self.bare(var.ty)), TyKind::Fn(..))),
            Target::Definition(_) | Target::Binder(_) => {
                let ((ty, _), clean, _) = self.probe(|cx| cx.expr_hinted(n, None));
                clean && matches!(self.t.kind(self.bare(ty)), TyKind::Fn(..))
            }
            _ => false,
        }
    }

    fn mapper_arm(
        &mut self,
        arm: NodeId,
        error: TyId,
        value: Option<ValueId>,
        mapped: TyId,
    ) -> (TyId, Option<ValueId>) {
        let [pat, body] = *self.kids(arm) else {
            unreachable!("a mapper arm is a pattern and a value");
        };
        self.depth += 1;
        let (scope, holds) = (self.scope_slots.len(), self.freezes.len());
        let owners = self.owner_mark();
        self.temp(error, value);
        let subject = Subject {
            anchors: 0,
            ty: error,
            value,
            place: None,
            address: None,
            owned: true,
            viewed: false,
            writable: false,
        };
        let id = self.pattern(pat, error);
        self.check_lends(id, false);
        let matrix = self.patterns.matrix.len();
        self.patterns.matrix.push(id);
        if let Some(missing) = self.pattern_missing(matrix, error) {
            let message = format!("a `?=>` arm pattern is refutable; missing `{missing}`");
            self.refuse("LANG-17", pat, message);
        }
        self.patterns.matrix.truncate(matrix);
        let subject = self.chosen_pattern(id, subject, pat);
        self.bind_pattern(id, subject, false);
        let (t, v) = self.expr(body, expect(mapped));
        self.pattern_scope_end(scope, holds, owners, body, t, v);
        self.depth -= 1;
        (t, v)
    }
}
