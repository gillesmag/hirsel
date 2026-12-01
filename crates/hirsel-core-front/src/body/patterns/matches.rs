use super::*;
use hirsel_core_layout::{Body as ShapeBody, Row};

#[derive(Clone, Copy, Debug, serde::Serialize, serde::Deserialize)]
struct Constructor {
    ty: TypeId,
    case: Option<u32>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct Arm {
    // The gate is empty. Replacing its jump keeps scrutinee evaluation and takes
    // every operation belonging to the arm off the reachable path.
    gate: Option<BlockId>,
    next: Option<BlockId>,
    // A final unguarded arm needs no tests: exhaustiveness supplies the edge.
    tests: Option<(BlockId, BlockId)>,
    constructors: Vec<Constructor>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub(crate) struct MatchArms(Vec<Arm>);

impl MatchArms {
    pub(in crate::body) fn substitute(&mut self, mut ty: impl FnMut(TypeId) -> TypeId) {
        for constructor in self.0.iter_mut().flat_map(|arm| &mut arm.constructors) {
            constructor.ty = ty(constructor.ty);
        }
    }
}

struct Inhabitants<'a> {
    rows: &'a [Row],
    rigid_empty: bool,
    visiting: HashSet<TypeId>,
    inhabited: HashSet<TypeId>,
}

impl<'a> Inhabitants<'a> {
    fn new(rows: &'a [Row], rigid_empty: bool) -> Self {
        Self {
            rows,
            rigid_empty,
            visiting: HashSet::default(),
            inhabited: HashSet::default(),
        }
    }

    fn constructor(&mut self, Constructor { ty, case }: Constructor) -> bool {
        match case {
            Some(case) => match self.rows[ty.index()].fields(Some(case)) {
                Some(fields) => fields.iter().all(|field| self.field(&field.ty)),
                None => true,
            },
            None => self.value(ty),
        }
    }

    fn value(&mut self, ty: TypeId) -> bool {
        if self.inhabited.contains(&ty) {
            return true;
        }
        let shape = &self.rows[ty.index()];
        if shape.name == "Never" || self.rigid_empty && shape.name.starts_with('$') {
            return false;
        }
        // A finite value needs a constructor that bottoms out. A failed search
        // through an active row can still succeed outside that row's context.
        if !self.visiting.insert(ty) {
            return false;
        }
        let inhabited = match &shape.body {
            ShapeBody::Record(fields) => fields.iter().all(|field| self.field(&field.ty)),
            ShapeBody::Variant(cases) => cases
                .iter()
                .any(|case| case.fields.iter().all(|field| self.field(&field.ty))),
        };
        self.visiting.remove(&ty);
        if inhabited {
            self.inhabited.insert(ty);
        }
        inhabited
    }

    fn field(&mut self, field: &FieldTy) -> bool {
        match field {
            FieldTy::Inline(row)
            | FieldTy::Box(row)
            | FieldTy::Rc(row)
            | FieldTy::Arc(row)
            | FieldTy::Shared(row) => self.value(TypeId(row.0)),
            FieldTy::Array(element, n) => *n == 0 || self.field(element),
            FieldTy::View(inner) | FieldTy::Locator(inner) => self.field(inner),
            // Collections can be empty. Region references and links have their
            // own construction rules and do not supply an inline constructor.
            _ => true,
        }
    }
}

pub(in crate::body) fn erase_arms(rows: &[Row], body: &mut Body, matches: &[MatchArms]) {
    let mut types = Inhabitants::new(rows, false);
    for MatchArms(arms) in matches {
        let mut last = true;
        let mut erased = false;
        for arm in arms.iter().rev() {
            if let Some(gate) = arm.gate
                && arm.constructors.iter().any(|&c| !types.constructor(c))
            {
                redirect(body, gate, if last { None } else { arm.next });
                erased = true;
            } else if last {
                if erased && let Some((from, to)) = arm.tests {
                    redirect(body, from, Some(to));
                }
                last = false;
            }
        }
    }
}

fn redirect(body: &mut Body, from: BlockId, to: Option<BlockId>) {
    body.blocks[from.index()].decision = false;
    body.terminators[from.index()] = match to {
        Some(target) => {
            let edge = EdgeId(body.edges.len() as u32);
            body.edges.push(Edge {
                target,
                args: PoolRange::EMPTY,
                cold: false,
            });
            Terminator::Jump(edge)
        }
        None => Terminator::Unreachable,
    };
}

impl Cx<'_, '_, '_> {
    fn erasure_constructors(&mut self, id: u32, constructors: &mut Vec<Constructor>) {
        let pat = self.pat(id);
        let ty = self.pattern_type(pat.ty);
        let case = match pat.head {
            Head::Product(case) => case,
            _ => None,
        };
        if matches!(
            self.t.kind(ty),
            TyKind::Adt(..)
                | TyKind::Tuple(_)
                | TyKind::Array(..)
                | TyKind::Never
                | TyKind::Param(_)
        ) && let Some(ty) = self.e.type_row(self.p, &mut self.t, ty)
        {
            let c = Constructor { ty, case };
            if !Inhabitants::new(&self.e.module.types, true).constructor(c) {
                constructors.push(c);
            }
        }
        for i in 0..pat.fields.len {
            let child = self.patterns.fields[(pat.fields.start + i) as usize];
            if matches!(self.pat_head(child), Head::Product(Some(_))) {
                self.erasure_constructors(child, constructors);
            } else if matches!(self.pat_head(child), Head::Product(None)) {
                // A product's own inhabitation is already implied by its parent.
                self.erasure_nested_constructors(child, constructors);
            }
        }
    }

    fn erasure_nested_constructors(&mut self, id: u32, constructors: &mut Vec<Constructor>) {
        let fields = self.pat_fields(id);
        for i in 0..fields.len {
            let child = self.patterns.fields[(fields.start + i) as usize];
            match self.pat_head(child) {
                Head::Product(Some(_)) => self.erasure_constructors(child, constructors),
                Head::Product(None) => self.erasure_nested_constructors(child, constructors),
                _ => {}
            }
        }
    }

    pub(in crate::body) fn match_(
        &mut self,
        n: NodeId,
        want: Option<Want>,
    ) -> (TyId, Option<ValueId>) {
        let c = self.kids(n);
        let selection = self.freezes.len();
        let mut subject = self.subject(c[0], false, None);
        if let Some(expected) = c[1..]
            .iter()
            .find_map(|&arm| self.pattern_holder_payload(self.kids(arm)[0], subject.ty))
        {
            let lends = c[1..]
                .iter()
                .any(|&arm| self.writes_mut_binding(self.kids(arm)[0]));
            subject = self.holder_subject(subject, expected, c[0], lends);
        }
        let selection = std::mem::replace(
            &mut self.patterns.selection,
            (selection, self.freezes.len()),
        );
        // A scrutinee temporary lives to the statement's end unless the chosen arm
        // takes it; when only some arms do, its flag says which (OWN-15, OWN-18).
        let temp = subject
            .place
            .is_none()
            .then(|| self.temp_index(subject.value))
            .flatten();
        if let Some(i) = temp {
            self.flag_temp(i, n);
        }
        let (mut took, mut kept) = (false, false);
        let mark = self.log.len();
        let was_dead = self.dead;
        let join = self.new_result_join();
        let matrix = self.patterns.matrix.len();
        let edge_mark = self.patterns.edges.len();
        let escape_mark = self.patterns.escaping.len();
        // A fixed want types the join; a view want, the first arm not diverging.
        let mut ty = want
            .filter(|w| self.fixed_want(*w) && !w.view)
            .map(|w| w.ty);
        let mut arms = Vec::new();
        if c.len() == 1 {
            self.end(Terminator::Unreachable, Some(n));
        }
        for (i, &arm) in c[1..].iter().enumerate() {
            let a = self.kids(arm);
            let id = self.pattern(a[0], subject.ty);
            self.check_lends(id, true);
            let guarded = a.len() == 3;
            let no = (i + 2 < c.len() && self.live()).then(|| self.new_block(&[]));
            let mut constructors = Vec::new();
            if self.live() {
                self.erasure_constructors(id, &mut constructors);
            }
            let gate = self.cur.filter(|_| !constructors.is_empty());
            if gate.is_some() {
                let entry = self.new_block(&[]);
                self.jump(entry, &[], a[0]);
                self.start(entry);
            }
            let before = self.cur;
            self.arm_tests(c[0], id, subject, no);
            if let (Some(from), Some(to)) = (before, self.cur) {
                arms.push(Arm {
                    gate,
                    next: no,
                    tests: (!guarded && from != to).then_some((from, to)),
                    constructors,
                });
            }
            if let Some(i) = temp {
                self.set_temp(i, Avail::Live);
            }
            self.depth += 1;
            let (scope, holds) = (self.scope_slots.len(), self.freezes.len());
            let owners = self.owner_mark();
            if guarded {
                let guarding = std::mem::replace(&mut self.patterns.guarding, true);
                self.bind_pattern(
                    id,
                    Subject {
                        owned: false,
                        ..subject
                    },
                    false,
                );
                self.patterns.guarding = guarding;
                let guard = std::mem::replace(&mut self.patterns.guard, true);
                let (_, cv) = self.expr(a[1], expect(BOOL));
                self.patterns.guard = guard;
                // A guard is a condition: its temporaries end with it.
                self.end_owners(owners, None, true, a[1]);
                if let (Some(cv), Some(no)) = (cv, no)
                    && self.live()
                {
                    let yes = self.new_block(&[]);
                    let ye = self.edge(yes, &[]);
                    let ne = self.edge(no, &[]);
                    self.decide(
                        Terminator::Branch {
                            condition: cv,
                            yes: ye,
                            no: ne,
                        },
                        a[1],
                    );
                    self.start(yes);
                }
                self.unfreeze(holds, |_| None);
                self.patterns.rebind = true;
            }
            let chosen = self.chosen_pattern(id, subject, a[0]);
            self.bind_pattern(id, chosen, false);
            self.patterns.rebind = false;
            let taken = temp.is_some_and(|i| !self.temp_live(i));
            let body = *a.last().unwrap();
            let (at, v) = self.arm_expr(n, body, self.arm_want(want, self.joined(n, ty)));
            if ty.is_none() && at != NEVER {
                ty = Some(at);
            }
            if !self.dead {
                took |= taken;
                kept |= !taken;
            }
            self.pattern_scope_end(scope, holds, owners, body, at, v);
            self.depth -= 1;
            if let Some(edge) = self.arm_edge(mark) {
                self.patterns.edges.push(edge);
            }
            self.goto(join, at, v, body);
            if !guarded {
                self.patterns.matrix.push(id);
            }
            if let Some(no) = no {
                self.start(no);
            }
        }
        if arms.iter().any(|arm| arm.gate.is_some()) {
            self.patterns.erasures.push(MatchArms(arms));
        }
        if let Some(missing) = self.pattern_missing(matrix, subject.ty) {
            let mut r = refusal(
                "LANG-17",
                self.cause(n),
                format!("match is missing `{missing}`"),
            );
            r.detail = Some(Box::new(RefusalDetail::MissingPattern {
                pattern: missing,
                close: self.close_brace(n),
            }));
            self.push_refusal(r);
        }
        if let Some(i) = temp {
            let avail = match (took, kept) {
                (true, true) => Avail::Maybe,
                (true, false) => Avail::Moved,
                _ => Avail::Live,
            };
            self.set_temp(i, avail);
        }
        let v = self.land(join);
        let mut edges = std::mem::take(&mut self.patterns.edges);
        self.merge(mark, &edges[edge_mark..], n);
        edges.truncate(edge_mark);
        self.patterns.edges = edges;
        self.pattern_escapes(escape_mark);
        self.patterns.selection = selection;
        self.dead |= was_dead;
        self.patterns.matrix.truncate(matrix);
        (ty.unwrap_or(NEVER), v)
    }
}
