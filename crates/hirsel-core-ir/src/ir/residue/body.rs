use super::loops::relations::{Relations, Word};
use super::{Interval, domain::invert};
use crate::{decode::DecodeBudget, *};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Name {
    Value(ValueId),
    Local(SlotId),
    Cursor(ValueId),
    Length(ValueId),
    Frozen(usize),
}

#[derive(Clone, Default)]
pub(super) struct State {
    relations: Relations,
    ranges: BTreeMap<Name, Interval>,
    reads: BTreeMap<ValueId, Name>,
    // Each relation is left <= right, or left < right when strict.
    order: BTreeSet<(Name, Name, bool)>,
}

impl State {
    fn name(&self, v: ValueId) -> Name {
        self.reads.get(&v).copied().unwrap_or(Name::Value(v))
    }

    fn forget(&mut self, n: Name) {
        if let Name::Value(v) = n {
            self.relations.forget(v);
        }
        self.ranges.remove(&n);
        self.order.retain(|(a, b, _)| *a != n && *b != n);
        self.reads.retain(|v, k| *k != n && Name::Value(*v) != n);
    }

    pub fn range(&self, f: &Facts, v: ValueId) -> Option<Interval> {
        self.ranges
            .get(&self.name(v))
            .copied()
            .or(f.base[v.index()])
    }

    fn assign(&mut self, f: &Facts, v: ValueId, q: Option<Interval>) {
        if let Some(q) = q
            && Some(q) != f.base[v.index()]
        {
            self.ranges.insert(self.name(v), q);
        }
    }

    pub(super) fn fits(&self, f: &Facts, op: BinaryOp, x: ValueId, y: ValueId) -> bool {
        if !f.word(x) {
            return false;
        }
        let (a, b) = (f.term(x), f.term(y));
        match op {
            BinaryOp::Add => self.relations.add_fits(a, b),
            BinaryOp::Mul => self.relations.mul_fits(a, b),
            _ => false,
        }
    }

    pub fn same_value(&self, a: ValueId, b: ValueId) -> bool {
        self.name(a) == self.name(b)
    }

    pub fn implies(&self, f: &Facts, a: ValueId, op: CompareOp, b: ValueId) -> bool {
        let (Some(ra), Some(rb)) = (self.range(f, a), self.range(f, b)) else {
            return false;
        };
        if ra.implies(op, rb) {
            return true;
        }
        if f.word(a) && self.relations.implies(f.term(a), op, f.term(b)) {
            return true;
        }
        let (a, b) = (self.name(a), self.name(b));
        let le = |a, b| {
            a == b || self.order.contains(&(a, b, false)) || self.order.contains(&(a, b, true))
        };
        let lt = |a, b| self.order.contains(&(a, b, true));
        match op {
            CompareOp::Lt => lt(a, b),
            CompareOp::Le => le(a, b),
            CompareOp::Gt => lt(b, a),
            CompareOp::Ge => le(b, a),
            CompareOp::Eq => le(a, b) && le(b, a),
            CompareOp::Ne => lt(a, b) || lt(b, a),
        }
    }

    fn assume(&mut self, f: &Facts, a: ValueId, op: CompareOp, b: ValueId) {
        let (Some(ra), Some(rb)) = (self.range(f, a), self.range(f, b)) else {
            return;
        };
        match op {
            CompareOp::Gt => self.assume(f, b, CompareOp::Lt, a),
            CompareOp::Ge => self.assume(f, b, CompareOp::Le, a),
            CompareOp::Eq => {
                self.assume(f, a, CompareOp::Le, b);
                self.assume(f, b, CompareOp::Le, a);
            }
            CompareOp::Le | CompareOp::Lt => {
                let strict = op == CompareOp::Lt;
                self.order.insert((self.name(a), self.name(b), strict));
                if f.word(a) {
                    self.relations
                        .edge(f.term(a), f.term(b), -i128::from(strict));
                }
                self.assign(
                    f,
                    a,
                    ra.intersect(Interval {
                        lo: ra.lo,
                        hi: rb.hi - i128::from(strict),
                    }),
                );
                self.assign(
                    f,
                    b,
                    rb.intersect(Interval {
                        lo: ra.lo + i128::from(strict),
                        hi: rb.hi,
                    }),
                );
            }
            CompareOp::Ne => {
                if rb.lo == rb.hi && ra.hi == rb.hi && ra.lo < ra.hi {
                    self.assign(
                        f,
                        a,
                        Some(Interval {
                            lo: ra.lo,
                            hi: ra.hi - 1,
                        }),
                    );
                }
            }
        }
    }

    /// A copy keeps its frozen upper bounds. After a unit increment only a
    /// strict bound survives, and it becomes inclusive.
    fn frozen_upper(&self, value: ValueId, increment: bool) -> Vec<(Name, bool)> {
        let name = self.name(value);
        let first = (name, Name::Frozen(0), false);
        let last = (name, Name::Frozen(usize::MAX), true);
        self.order
            .range(first..=last)
            .filter_map(|&(_, bound, strict)| {
                (!increment || strict).then_some((bound, strict && !increment))
            })
            .collect()
    }

    fn join(&mut self, f: &Facts, other: &Self, widen: bool) -> bool {
        let lost = self.relations.intersect(&other.relations);
        let reads = self.reads.len();
        let order = self.order.len();
        self.reads.retain(|v, n| other.reads.get(v) == Some(n));
        self.order.retain(|p| other.order.contains(p));
        let mut changed = lost || reads != self.reads.len() || order != self.order.len();
        self.ranges.retain(|n, q| {
            let Some(&r) = other.ranges.get(n) else {
                changed = true;
                return false;
            };
            let limit = f.limit(*n);
            let mut next = if widen { q.widen(r, limit) } else { q.join(r) };
            // Widen a closed scalar to a comparison threshold first. A
            // missed reset widens past it on the next incoming edge.
            if widen
                && matches!(n, Name::Local(_))
                && r.hi > q.hi
                && let Some(&bound) = f.thresholds.range(r.hi..).next()
            {
                next.hi = next.hi.min(bound);
            }
            changed |= next != *q || next == limit;
            *q = next;
            next != limit
        });
        changed
    }
}

pub(super) struct Facts<'a> {
    pub b: &'a Body,
    base: Vec<Option<Interval>>,
    pub defs: Vec<Option<usize>>,
    places: Vec<Option<Name>>,
    frozen_types: Vec<Ty>,
    thresholds: BTreeSet<i128>,
    pub bounds: Vec<Vec<wf::places::ElementBound>>,
}

/// A scalar slot whose contents can change only through direct scalar stores.
pub(super) fn isolated_locals(b: &Body) -> Vec<Option<SlotId>> {
    let mut isolated: Vec<_> = b
        .slots
        .iter()
        .map(|p| matches!(p,PlaceTy::Value(t) if t.int().is_some()))
        .collect();
    let mut slots = Vec::new();
    for a in &b.addresses {
        let root = match a.base {
            AddressBase::Slot(s) => Some(s),
            AddressBase::Address(p) => slots[p.index()],
            _ => None,
        };
        if let Some(s) = root
            && (a.steps.len != 0 || b.slots[s.index()] != a.ty)
        {
            isolated[s.index()] = false;
        }
        slots.push(root);
    }
    for inst in &b.insts {
        extent::visit_operands(
            b,
            inst,
            |u| {
                if u >= b.values.len()
                    && let Some(s) = slots[u - b.values.len()]
                    && !matches!(
                        inst,
                        Inst::Read {
                            mode: ReadMode::Bits,
                            ..
                        } | Inst::Store { .. }
                            | Inst::Address { .. }
                    )
                {
                    isolated[s.index()] = false;
                }
            },
            |_| {},
        );
    }
    slots
        .into_iter()
        .map(|s| s.filter(|s| isolated[s.index()]))
        .collect()
}

impl<'a> Facts<'a> {
    pub fn new(m: &Module, function: &'a Function) -> Self {
        let b = function.body.as_ref().unwrap();
        let sig = &m.signatures[function.signature.index()];
        let slots = isolated_locals(b);
        let mut defs = vec![None; b.values.len()];
        let mut base: Vec<_> = b.values.iter().copied().map(Interval::of).collect();
        for (i, inst) in b.insts.iter().enumerate() {
            extent::visit_operands(
                b,
                inst,
                |_| {},
                |v| {
                    if v < defs.len() {
                        defs[v] = Some(i)
                    }
                },
            );
            if let Inst::Const { result, bits } = *inst {
                base[result.index()] = Interval::literal(bits, b.values[result.index()]);
            }
        }
        // Only projections embedded in the lent bytes are immutable. Following
        // a pointer (including a seq data word) ends this proof.
        let views: BTreeSet<_> = b.blocks[0]
            .params
            .get(&b.pools.values)
            .unwrap()
            .iter()
            .skip(usize::from(sig.dest.is_some()))
            .zip(&sig.params)
            .filter_map(|(&v, p)| {
                matches!(
                    p,
                    Param::Address {
                        loan: Loan::View,
                        ..
                    }
                )
                .then_some(v)
            })
            .collect();
        let mutable: BTreeSet<_> = b.blocks[0]
            .params
            .get(&b.pools.values)
            .unwrap()
            .iter()
            .skip(usize::from(sig.dest.is_some()))
            .zip(&sig.params)
            .filter_map(|(&v, p)| {
                matches!(
                    p,
                    Param::Address {
                        loan: Loan::Mut,
                        ..
                    }
                )
                .then_some(v)
            })
            .collect();
        let cursors: BTreeSet<_> = b.blocks[0]
            .params
            .get(&b.pools.values)
            .unwrap()
            .iter()
            .skip(usize::from(sig.dest.is_some()))
            .zip(&sig.params)
            .filter_map(|(&v, p)| {
                matches!(
                    p,
                    Param::Address {
                        loan: Loan::Mut,
                        place: PlaceTy::Value(Ty::Scalar(hirsel_core_layout::Scalar::U64))
                    }
                )
                .then_some(v)
            })
            .collect();
        let entry_reentered = (0..b.blocks.len()).any(|i| successors(b, i).contains(&BlockId(0)));
        // Include each projection's type. Reinterpreting the same pointer as a
        // different row can give its field zero a different offset.
        type FrozenPath = (ValueId, Vec<(PlaceTy, Vec<Step>)>);
        let mut paths: Vec<Option<FrozenPath>> = Vec::new();
        let mut frozen = std::collections::HashMap::new();
        let mut frozen_types = Vec::new();
        let places =
            b.addresses
                .iter()
                .enumerate()
                .map(|(i, a)| {
                    let mut path = match a.base {
                        AddressBase::Value(v) if !entry_reentered && views.contains(&v) => {
                            Some((v, Vec::new()))
                        }
                        AddressBase::Address(p) => paths[p.index()].clone(),
                        _ => None,
                    };
                    let steps = a.steps.get(&b.pools.steps).unwrap();
                    if steps.iter().all(|s| {
                        matches!(s, Step::Field(_) | Step::CaseField { .. } | Step::Seq(_))
                    }) {
                        if let Some((_, p)) = &mut path {
                            p.push((a.ty, steps.to_vec()));
                        }
                    } else {
                        path = None;
                    }
                    paths.push(path.clone());
                    if let Some(s) = slots[i] {
                        return Some(Name::Local(s));
                    }
                    let PlaceTy::Value(ty) = a.ty else {
                        return None;
                    };
                    if !entry_reentered
                        && steps.is_empty()
                        && let AddressBase::Value(v) = a.base
                        && cursors.contains(&v)
                        && ty == Ty::Scalar(hirsel_core_layout::Scalar::U64)
                    {
                        return Some(Name::Cursor(v));
                    }
                    // Only the header of a direct exclusive argument. Never
                    // identify two embedded containers by their common root.
                    if !entry_reentered && steps == [Step::Field(0), Step::Seq(SeqWord::Len)] {
                        let base = match a.base {
                            AddressBase::Address(parent)
                                if b.addresses[parent.index()].steps.len == 0 =>
                            {
                                b.addresses[parent.index()].base
                            }
                            base => base,
                        };
                        if let AddressBase::Value(mut v) = base {
                            if let Some(Inst::Pointer { address, .. }) =
                                defs[v.index()].map(|i| &b.insts[i])
                                && let source = &b.addresses[address.index()]
                                && source.steps.len == 0
                                && let AddressBase::Value(root) = source.base
                            {
                                v = root;
                            }
                            if mutable.contains(&v) {
                                return Some(Name::Length(v));
                            }
                        }
                    }
                    let key = (path?, ty);
                    let id = *frozen.entry(key).or_insert_with(|| {
                        frozen_types.push(ty);
                        frozen_types.len() - 1
                    });
                    Some(Name::Frozen(id))
                })
                .collect();
        let thresholds = b
            .insts
            .iter()
            .filter_map(|inst| {
                let Inst::Compare {
                    op: CompareOp::Eq,
                    right,
                    ..
                } = *inst
                else {
                    return None;
                };
                let r = base[right.index()]?;
                (r.lo == r.hi && r.hi > 0).then_some(r.hi - 1)
            })
            .take(8)
            .collect();
        Self {
            b,
            thresholds,
            base,
            defs,
            places,
            frozen_types,
            bounds: wf::places::inline_bounds(m, b),
        }
    }

    pub fn frozen(&self, a: AddressId) -> bool {
        matches!(self.places[a.index()], Some(Name::Frozen(_)))
    }

    fn limit(&self, n: Name) -> Interval {
        let ty = match n {
            Name::Value(v) => self.b.values[v.index()],
            Name::Local(s) => {
                let PlaceTy::Value(ty) = self.b.slots[s.index()] else {
                    unreachable!("the scalar residue map records only value slots")
                };
                ty
            }
            Name::Cursor(_) | Name::Length(_) => Ty::Scalar(hirsel_core_layout::Scalar::U64),
            Name::Frozen(i) => self.frozen_types[i],
        };
        Interval::of(ty).unwrap()
    }

    fn word(&self, v: ValueId) -> bool {
        self.b.values[v.index()] == Ty::Scalar(hirsel_core_layout::Scalar::U64)
    }

    fn term(&self, v: ValueId) -> Word {
        match self.def(v) {
            Some(Inst::Const { bits, .. }) => Word::Const(*bits),
            _ => Word::Value(v),
        }
    }

    pub fn def(&self, v: ValueId) -> Option<&Inst> {
        self.defs[v.index()].map(|i| &self.b.insts[i])
    }

    /// For unsigned lo + (hi - lo) / d with d >= 2, lo <= index < hi whenever lo < hi.
    pub fn partition_index(&self, s: &State, v: ValueId) -> Option<(ValueId, ValueId)> {
        let Inst::Binary {
            op: BinaryOp::Add,
            left: lo,
            right: offset,
            ..
        } = *self.def(v)?
        else {
            return None;
        };
        let Inst::Binary {
            op: BinaryOp::Div,
            left: gap,
            right: divisor,
            ..
        } = *self.def(offset)?
        else {
            return None;
        };
        let Inst::Binary {
            op: BinaryOp::Sub,
            left: hi,
            right: base,
            ..
        } = *self.def(gap)?
        else {
            return None;
        };
        (s.same_value(lo, base)
            && s.range(self, divisor)?.lo >= 2
            && !self.b.values[v.index()].int()?.0)
            .then_some((lo, hi))
    }

    pub fn transfer(&self, s: &mut State, inst: &Inst, returns: &[Vec<Option<Interval>>]) {
        // An instruction can execute again. Its new SSA result cannot inherit
        // the interval or order of the previous loop iteration.
        extent::visit_operands(
            self.b,
            inst,
            |_| {},
            |v| {
                if v < self.base.len() {
                    s.forget(Name::Value(ValueId(v as u32)))
                }
            },
        );
        // Keep equalities between SSA snapshots. Any possible mutation or
        // escape detaches the cursor from those snapshots before a new read.
        if !matches!(
            inst,
            Inst::Read {
                mode: ReadMode::Bits,
                ..
            } | Inst::Address { .. }
                | Inst::Const { .. }
                | Inst::Compare { .. }
                | Inst::Binary { .. }
                | Inst::IntArith { .. }
                | Inst::Unary { .. }
                | Inst::BuiltinUse { .. }
                | Inst::ScalarUnary { .. }
                | Inst::Convert { .. }
                | Inst::Step { .. }
        ) {
            // A scalar element store writes through the data pointer.
            // Header stores, resize operations and unknown calls end the
            // length binding, including on a path that rejoins the loop.
            let preserves_length = match *inst {
                Inst::Pointer { .. } => true,
                Inst::Store { address, .. } => {
                    let a = &self.b.addresses[address.index()];
                    matches!(a.ty, PlaceTy::Value(Ty::Scalar(_)))
                        && matches!(
                            a.steps.get(&self.b.pools.steps).unwrap(),
                            [Step::Deref, Step::Index(_) | Step::Byte(_)]
                        )
                }
                _ => false,
            };
            let keep = |p: &Name| {
                !matches!(p, Name::Cursor(_)) && (preserves_length || !matches!(p, Name::Length(_)))
            };
            s.reads.retain(|_, p| keep(p));
            s.ranges.retain(|p, _| keep(p));
            s.order.retain(|(x, y, _)| keep(x) && keep(y));
        }
        match *inst {
            Inst::Read {
                result,
                address,
                mode: ReadMode::Bits,
            } => {
                if let Some(p) = self.places[address.index()] {
                    if self.word(result)
                        && let Some((&old, _)) = s.reads.iter().find(|&(_, n)| *n == p)
                    {
                        s.relations.edge(self.term(result), self.term(old), 0);
                        s.relations.edge(self.term(old), self.term(result), 0);
                    }
                    s.reads.insert(result, p);
                }
            }
            Inst::Store { address, value } => {
                if let Some(p) = self.places[address.index()] {
                    let range = s.range(self, value);
                    let upper = if matches!(p, Name::Local(_)) {
                        s.frozen_upper(value, false)
                    } else {
                        Vec::new()
                    };
                    s.forget(p);
                    s.order
                        .extend(upper.into_iter().map(|(bound, strict)| (p, bound, strict)));
                    if let Some(q) = range
                        && q != self.limit(p)
                    {
                        s.ranges.insert(p, q);
                    }
                }
            }
            Inst::StorageLive { slot } | Inst::StorageDead { slot } => s.forget(Name::Local(slot)),
            Inst::Binary {
                op,
                result,
                left,
                right,
                ..
            } => {
                self.exact(s, op, left, right, result);
                let q = s
                    .range(self, left)
                    .zip(s.range(self, right))
                    .and_then(|(a, b)| a.binary(op, b));
                let ty = self.base[result.index()];
                // Shl shifts bits out even on successful execution.
                let q = q.zip(ty).and_then(|(q, t)| {
                    if op == BinaryOp::Shl && !t.contains(q) {
                        None
                    } else {
                        t.intersect(q)
                    }
                });
                s.assign(self, result, q);
                if op == BinaryOp::Add
                    && self.b.values[result.index()] == Ty::Scalar(hirsel_core_layout::Scalar::U64)
                    && s.range(self, right) == Some(Interval { lo: 1, hi: 1 })
                {
                    let upper = s.frozen_upper(left, true);
                    s.order.extend(
                        upper
                            .into_iter()
                            .map(|(bound, strict)| (Name::Value(result), bound, strict)),
                    );
                }
                if let Some((lo, hi)) = self.partition_index(s, result)
                    && s.implies(self, lo, CompareOp::Lt, hi)
                {
                    s.assume(self, lo, CompareOp::Le, result);
                    s.assume(self, result, CompareOp::Lt, hi);
                }
            }
            Inst::IntArith {
                op,
                result,
                left,
                right,
                mode,
                ..
            } => {
                let op = match op {
                    ArithOp::Add => BinaryOp::Add,
                    ArithOp::Sub => BinaryOp::Sub,
                    ArithOp::Mul => BinaryOp::Mul,
                    ArithOp::Div => BinaryOp::Div,
                };
                if mode == ArithMode::Checked && s.fits(self, op, left, right) {
                    self.exact(s, op, left, right, result);
                }
                if let Some(q) = s
                    .range(self, left)
                    .zip(s.range(self, right))
                    .and_then(|(a, b)| a.binary(op, b))
                    && self.base[result.index()].is_some_and(|t| t.contains(q))
                    && !(op == BinaryOp::Div
                        && mode == ArithMode::Checked
                        && s.range(self, right).is_some_and(|r| r.lo <= 0 && r.hi >= 0))
                {
                    s.assign(self, result, Some(q));
                }
            }
            Inst::Convert {
                result,
                operand,
                mode: ConvertMode::Widen | ConvertMode::TryNarrow | ConvertMode::Truncate,
                ..
            } => {
                if let Some(q) = s.range(self, operand)
                    && self.base[result.index()].is_some_and(|t| t.contains(q))
                {
                    s.assign(self, result, Some(q));
                }
            }
            Inst::Call { call } => {
                let c = &self.b.calls[call.index()];
                if let Callee::Direct(g) = c.callee {
                    for (&v, &q) in c
                        .results
                        .get(&self.b.pools.values)
                        .unwrap()
                        .iter()
                        .zip(&returns[g.index()])
                    {
                        s.assign(self, v, q);
                    }
                }
            }
            _ => {}
        }
    }

    /// Visit each block at convergence, then release its entry state. Only
    /// blocks in the same component can send facts back to it.
    pub fn visit_sites<E>(
        &self,
        args: &[Option<Interval>],
        returns: &[Vec<Option<Interval>>],
        mut visit: impl FnMut(usize, Option<usize>, &State) -> Result<(), E>,
    ) -> Result<(), E> {
        let b = self.b;
        let BodyComponents { groups, group_of } =
            // unbounded-ok: this walk uses the CFG of an already built or admitted CoreIR body.
            BodyComponents::new(b, &DecodeBudget::built().debit())
                .expect("well-formed CoreIR component graph");
        let mut entry = vec![None; b.blocks.len()];
        let mut initial = State::default();
        for (&v, &r) in b.blocks[0]
            .params
            .get(&b.pools.values)
            .unwrap()
            .iter()
            .zip(args)
        {
            initial.assign(self, v, r);
        }
        entry[0] = Some(initial);
        let mut todo = VecDeque::new();
        let mut queued = vec![false; b.blocks.len()];
        for (group, blocks) in groups.into_iter().enumerate().rev() {
            for &i in &blocks {
                if entry[i].is_some() {
                    todo.push_back(i);
                    queued[i] = true;
                }
            }
            while let Some(i) = todo.pop_front() {
                queued[i] = false;
                let state = entry[i].clone().expect("queued block has entry facts");
                self.propagate(i, state, returns, |j, incoming| {
                    let changed = match &mut entry[j] {
                        Some(old) => old.join(self, &incoming, j <= i),
                        slot @ None => {
                            *slot = Some(incoming);
                            true
                        }
                    };
                    if changed && group_of[j] == group && !queued[j] {
                        todo.push_back(j);
                        queued[j] = true;
                    }
                });
            }
            for i in blocks {
                let Some(mut state) = entry[i].take() else {
                    continue;
                };
                let insts = b.blocks[i].insts;
                for at in insts.start..insts.start + insts.len {
                    visit(i, Some(at as usize), &state)?;
                    self.transfer(&mut state, &b.insts[at as usize], returns);
                }
                visit(i, None, &state)?;
            }
        }
        Ok(())
    }

    fn exact(&self, s: &mut State, op: BinaryOp, left: ValueId, right: ValueId, result: ValueId) {
        if self.word(result) {
            let (x, y, z) = (self.term(left), self.term(right), self.term(result));
            match op {
                BinaryOp::Add => s.relations.sum(x, y, z),
                BinaryOp::Sub => s.relations.subtract(x, y, z),
                BinaryOp::Mul => s.relations.product(x, y, z),
                _ => {}
            }
        }
    }

    fn refine(&self, s: &mut State, v: ValueId, truth: bool, depth: u8) {
        if depth == 0 {
            return;
        }
        match self.def(v) {
            Some(&Inst::Compare {
                op, left, right, ..
            }) => s.assume(self, left, if truth { op } else { invert(op) }, right),
            Some(&Inst::Unary {
                op: UnaryOp::Not,
                operand,
                ..
            }) => self.refine(s, operand, !truth, depth - 1),
            Some(&Inst::Binary {
                op, left, right, ..
            }) if matches!(
                (op, truth),
                (BinaryOp::BitAnd, true) | (BinaryOp::BitOr, false)
            ) =>
            {
                self.refine(s, left, truth, depth - 1);
                self.refine(s, right, truth, depth - 1);
            }
            Some(&Inst::IntArith {
                mode: ArithMode::Checked,
                flag: Some(flag),
                op,
                left,
                right,
                result,
            }) if !truth && flag == v => {
                let op = match op {
                    ArithOp::Add => BinaryOp::Add,
                    ArithOp::Sub => BinaryOp::Sub,
                    ArithOp::Mul => BinaryOp::Mul,
                    ArithOp::Div => return,
                };
                self.exact(s, op, left, right, result);
            }
            _ => {}
        }
    }

    fn propagate(
        &self,
        i: usize,
        mut s: State,
        returns: &[Vec<Option<Interval>>],
        mut push: impl FnMut(usize, State),
    ) {
        let b = self.b;
        for inst in b.blocks[i].insts.get(&b.insts).unwrap() {
            if let Some(fail) = inst.fail(b) {
                push(fail.index(), State::default());
            }
            self.transfer(&mut s, inst, returns);
        }
        let mut edge = |id: EdgeId, mut s: State| {
            let e = &b.edges[id.index()];
            let params = b.blocks[e.target.index()]
                .params
                .get(&b.pools.values)
                .unwrap();
            let ranges: Vec<_> = e
                .args
                .get(&b.pools.values)
                .unwrap()
                .iter()
                .map(|&v| s.range(self, v))
                .collect();
            for &p in params {
                s.forget(Name::Value(p));
            }
            for (&p, r) in params.iter().zip(ranges) {
                s.assign(self, p, r);
            }
            push(e.target.index(), s);
        };
        match b.terminators[i] {
            Terminator::Jump(e) => edge(e, s),
            Terminator::Branch { condition, yes, no } => {
                let mut t = s.clone();
                self.refine(&mut t, condition, true, 8);
                self.refine(&mut s, condition, false, 8);
                edge(yes, t);
                edge(no, s);
            }
            Terminator::Switch {
                arms, otherwise, ..
            } => {
                for arm in arms.get(&b.pools.arms).unwrap() {
                    edge(arm.edge, s.clone());
                }
                edge(otherwise, s);
            }
            Terminator::Raise {
                cleanup: Some(t), ..
            } => push(t.index(), s),
            _ => {}
        }
    }
}
