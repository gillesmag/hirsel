use super::decision::SWITCH_ARMS;
use super::*;
use hirsel_core_layout::{Body as ShapeBody, Row};

#[derive(Clone, Copy, Debug, serde::Serialize, serde::Deserialize)]
struct Constructor {
    ty: TypeId,
    case: Option<u32>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
enum Requirement {
    Constructor(Constructor),
    Any(Vec<Vec<Requirement>>),
}

impl Requirement {
    fn substitute(&mut self, ty: &mut impl FnMut(TypeId) -> TypeId) {
        match self {
            Self::Constructor(c) => c.ty = ty(c.ty),
            Self::Any(alts) => {
                for requirement in alts.iter_mut().flatten() {
                    requirement.substitute(ty);
                }
            }
        }
    }

    fn inhabited(&self, types: &mut Inhabitants<'_>) -> bool {
        match self {
            Self::Constructor(c) => types.constructor(*c),
            Self::Any(alts) => alts
                .iter()
                .any(|alt| alt.iter().all(|r| r.inhabited(types))),
        }
    }
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct Arm {
    gate: Option<BlockId>,
    next: Option<BlockId>,
    tests: Option<(BlockId, BlockId)>,
    constructors: Vec<Requirement>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub(crate) struct MatchArms(Vec<Arm>);

impl MatchArms {
    pub(in crate::body) fn substitute(&mut self, mut ty: impl FnMut(TypeId) -> TypeId) {
        for constructor in self.0.iter_mut().flat_map(|arm| &mut arm.constructors) {
            constructor.substitute(&mut ty);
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
            FieldTy::View(inner) | FieldTy::Mut(inner) | FieldTy::Locator(inner) => {
                self.field(inner)
            }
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
                && arm.constructors.iter().any(|c| !c.inhabited(&mut types))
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
    pub(super) fn erasable(&mut self, id: u32) -> bool {
        let mut constructors = Vec::new();
        self.erasure_constructors(id, &mut constructors);
        !constructors.is_empty()
    }

    fn erasure_constructors(&mut self, id: u32, constructors: &mut Vec<Requirement>) {
        let pat = self.pat(id);
        if pat.head == Head::Or {
            let mut alts = Vec::new();
            for i in 0..pat.fields.len {
                let child = self.patterns.fields[(pat.fields.start + i) as usize];
                let mut requirements = Vec::new();
                self.erasure_constructors(child, &mut requirements);
                if requirements.is_empty() {
                    return;
                }
                alts.push(requirements);
            }
            constructors.push(Requirement::Any(alts));
            return;
        }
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
                constructors.push(Requirement::Constructor(c));
            }
        }
        self.erasure_nested_constructors(id, constructors);
    }

    fn erasure_nested_constructors(&mut self, id: u32, constructors: &mut Vec<Requirement>) {
        let fields = self.pat_fields(id);
        for i in 0..fields.len {
            let child = self.patterns.fields[(fields.start + i) as usize];
            match self.pat_head(child) {
                Head::Or | Head::Product(Some(_)) => self.erasure_constructors(child, constructors),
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
        let mut subject = self.subject(c[0], SubjectUse::Inspect, None);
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
        let mut ty = want
            .filter(|w| self.fixed_want(*w) && !w.view)
            .map(|w| w.ty);
        let mut arms = Vec::new();
        if c.len() == 1 {
            self.end(Terminator::Unreachable, Some(n));
        }
        let flat = c.len() > SWITCH_ARMS
            && c[1..].iter().all(|&arm| {
                let a = self.kids(arm);
                a.len() == 2
                    && matches!(
                        self.kind(a[0]),
                        NodeKind::ConstructorPattern
                            | NodeKind::BindPattern
                            | NodeKind::LiteralPattern
                            | NodeKind::Wildcard
                    )
            });
        let ids: Vec<_> = c[1..]
            .iter()
            .take_while(|_| flat)
            .map(|&arm| self.pattern(self.kids(arm)[0], subject.ty))
            .collect();
        let entries = if flat {
            self.match_switch(c[0], &ids, subject, n)
        } else {
            None
        };
        for (i, &arm) in c[1..].iter().enumerate() {
            let a = self.kids(arm);
            let id = match ids.get(i) {
                Some(&id) => id,
                None => self.pattern(a[0], subject.ty),
            };
            self.check_lends(id, true);
            let guarded = a.len() == 3;
            if let Some(entries) = &entries {
                self.start(entries[i]);
            }
            let no =
                (i + 2 < c.len() && self.live() && entries.is_none()).then(|| self.new_block(&[]));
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
            if entries.is_none() {
                self.arm_tests(c[0], id, subject, no);
            }
            if let (Some(from), Some(to)) = (before, self.cur) {
                arms.push(Arm {
                    gate,
                    next: no,
                    tests: (!guarded
                        && from != to
                        && (self.patterns.named.is_empty() || !self.has_choice(id)))
                    .then_some((from, to)),
                    constructors,
                });
            }
            if let Some(i) = temp {
                self.set_temp(i, Avail::Live);
            }
            self.depth += 1;
            let (scope, holds) = (self.scope_slots.len(), self.freezes.len());
            let owners = self.owner_mark();
            let body = *a.last().unwrap();
            let (at, v) =
                self.bind_chosen_arm(id, subject, a[0], guarded.then(|| a[1]), no, |cx| {
                    let taken = temp.is_some_and(|i| !cx.temp_live(i));
                    let arm_want = cx.arm_want(want, cx.joined(n, ty));
                    let (at, v) = cx.arm_expr(n, body, arm_want);
                    if ty.is_none() && at != NEVER {
                        ty = Some(at);
                    }
                    if !cx.dead {
                        took |= taken;
                        kept |= !taken;
                    }
                    cx.pattern_scope_end(scope, holds, owners, body, at, v);
                    (at, v)
                });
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
        self.end_selection();
        self.pattern_escapes(escape_mark);
        self.patterns.selection = selection;
        self.dead |= was_dead;
        self.patterns.matrix.truncate(matrix);
        (ty.unwrap_or(NEVER), v)
    }
}
