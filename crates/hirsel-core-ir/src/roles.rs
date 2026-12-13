use crate::{
    AddressBase, AddressId, AllocPlace, Arg, Body, Callee, FuncId, Function, Inst, Loan, Module,
    Param, PlaceTy, RaiseCause, Result_, SlotId, Step, Terminator, Transfer, TypeId, ValueId,
};
use hirsel_core_layout::{POINTER, SEQ_CARRIER, Ty};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum Root {
    Slot(SlotId),
    Param(u32),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum Role {
    Carrier(Root),
    Buffer(Root),
    Buffers,
    ViewBuffers,
}

#[derive(Clone, Copy)]
enum Loc {
    Carrier(Root, u64),
    Buffer(Root),
}

#[derive(Clone, Copy)]
enum Def {
    Other,
    Root(Root),
    Const(u64),
    Pointer(AddressId),
    Read(AddressId),
    Fresh,
    Grown(AddressId),
}

#[derive(Clone, Copy)]
enum Memo {
    Todo,
    Busy,
    Done(Option<Loc>),
}

struct Derive<'a> {
    m: &'a Module,
    b: &'a Body,
    defs: Vec<Def>,
    memo: Vec<Memo>,
}

/// Schema version of derived [`Facts`] ("Roles"). A product recording
/// [`BodyFacts`] includes it in its key; any change to fact semantics or derivation bumps it.
pub const FACTS_SCHEMA: u32 = 5;

#[derive(
    serde::Serialize, serde::Deserialize, Clone, Copy, Debug, Default, Eq, PartialEq, Hash,
)]
pub struct ParamFacts {
    pub sealed: bool,
    pub place_blind: bool,
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, Eq, PartialEq, Hash)]
pub struct BodyFacts {
    pub code: hirsel_core_ids::ContentHash,
    pub params: Vec<ParamFacts>,
}

#[derive(Debug, Eq, PartialEq)]
pub struct Facts {
    sealed: Vec<Vec<bool>>,
    blind: Vec<Vec<bool>>,
}

impl Facts {
    pub fn new(m: &Module) -> Self {
        Self::program(&[m], &[]).pop().expect("one module")
    }

    pub fn program(ms: &[&Module], recorded: &[BodyFacts]) -> Vec<Self> {
        let shapes: Vec<Vec<Option<Shape>>> = ms
            .iter()
            .map(|m| m.functions.iter().map(|f| shape(m, f)).collect())
            .collect();
        let mut facts: Vec<Facts> = ms
            .iter()
            .zip(&shapes)
            .map(|(m, shapes)| {
                let top: Vec<Vec<bool>> = shapes
                    .iter()
                    .zip(&m.functions)
                    .map(|(s, f)| {
                        let n = m.signatures[f.signature.index()].params.len();
                        (0..n)
                            .map(|i| {
                                s.as_ref().is_some_and(|s| {
                                    s.defs.iter().any(|d| {
                                        matches!(d, Def::Root(Root::Param(p)) if *p as usize == i)
                                    })
                                })
                            })
                            .collect()
                    })
                    .collect();
                let sealed = top
                    .iter()
                    .zip(&m.functions)
                    .map(|(t, f)| {
                        let sig = &m.signatures[f.signature.index()];
                        t.iter()
                            .zip(&sig.params)
                            .map(|(&t, p)| {
                                t && !matches!(
                                    p,
                                    Param::Address {
                                        loan: Loan::View,
                                        ..
                                    }
                                )
                            })
                            .collect()
                    })
                    .collect();
                Facts { sealed, blind: top }
            })
            .collect();
        enum Known<'a> {
            Held(usize, usize),
            Recorded(&'a [ParamFacts]),
        }
        let mut known = std::collections::HashMap::new();
        for (k, m) in ms.iter().enumerate() {
            for (f, function) in m.functions.iter().enumerate() {
                if function.body.is_some() {
                    known
                        .entry(m.code_identity(FuncId(f as u32)))
                        .or_insert(Known::Held(k, f));
                }
            }
        }
        for r in recorded {
            known.entry(r.code).or_insert(Known::Recorded(&r.params));
        }
        let links: Vec<(usize, usize, &Known)> = ms
            .iter()
            .enumerate()
            .flat_map(|(k, m)| {
                let known = &known;
                m.functions
                    .iter()
                    .enumerate()
                    .filter(|(_, function)| function.body.is_none())
                    .filter_map(move |(f, _)| {
                        Some((k, f, known.get(&m.code_identity(FuncId(f as u32)))?))
                    })
            })
            .collect();
        loop {
            let mut changed = false;
            for &(k, f, body) in &links {
                for p in 0..facts[k].sealed[f].len() {
                    let new = match *body {
                        Known::Held(j, g) => ParamFacts {
                            sealed: facts[j].sealed(FuncId(g as u32), p as u32),
                            place_blind: facts[j].place_blind(FuncId(g as u32), p as u32),
                        },
                        Known::Recorded(r) => r.get(p).copied().unwrap_or_default(),
                    };
                    let now = &mut facts[k];
                    for (now, new) in [
                        (&mut now.sealed[f][p], new.sealed),
                        (&mut now.blind[f][p], new.place_blind),
                    ] {
                        if *now != new {
                            *now = new;
                            changed = true;
                        }
                    }
                }
            }
            for (k, m) in ms.iter().enumerate() {
                for (i, s) in shapes[k].iter().enumerate() {
                    let Some(s) = s else { continue };
                    let n = facts[k].sealed[i].len();
                    let (sealed, blind) =
                        Seal::new(m, s.b, &s.defs, &s.locs, &facts[k]).facts(n, true);
                    let now = &mut facts[k];
                    for p in 0..n {
                        for (now, new) in [
                            (&mut now.sealed[i][p], sealed[p]),
                            (&mut now.blind[i][p], blind[p]),
                        ] {
                            if *now && !new {
                                *now = false;
                                changed = true;
                            }
                        }
                    }
                }
            }
            if !changed {
                return facts;
            }
        }
    }

    pub fn record(&self, m: &Module) -> Vec<BodyFacts> {
        self.rows(m, false)
    }

    pub fn consumed(&self, m: &Module) -> Vec<BodyFacts> {
        self.rows(m, true)
    }

    pub fn restore(m: &Module, consumed: &[BodyFacts]) -> Option<Self> {
        if consumed.len() != m.functions.len() {
            return None;
        }
        let mut facts = Self {
            sealed: Vec::with_capacity(consumed.len()),
            blind: Vec::with_capacity(consumed.len()),
        };
        for (f, row) in consumed.iter().enumerate() {
            if row.code != m.code_identity(FuncId(f as u32)) {
                return None;
            }
            facts
                .sealed
                .push(row.params.iter().map(|p| p.sealed).collect());
            facts
                .blind
                .push(row.params.iter().map(|p| p.place_blind).collect());
        }
        Some(facts)
    }

    fn rows(&self, m: &Module, declarations: bool) -> Vec<BodyFacts> {
        m.functions
            .iter()
            .enumerate()
            .filter(|(_, f)| declarations || f.body.is_some())
            .map(|(f, _)| BodyFacts {
                code: m.code_identity(FuncId(f as u32)),
                params: self.sealed[f]
                    .iter()
                    .zip(&self.blind[f])
                    .map(|(&sealed, &place_blind)| ParamFacts {
                        sealed,
                        place_blind,
                    })
                    .collect(),
            })
            .collect()
    }

    pub fn project(&self, functions: &[FuncId]) -> Self {
        Self {
            sealed: functions
                .iter()
                .map(|f| self.sealed[f.index()].clone())
                .collect(),
            blind: functions
                .iter()
                .map(|f| self.blind[f.index()].clone())
                .collect(),
        }
    }

    pub fn sealed(&self, f: FuncId, i: u32) -> bool {
        self.sealed[f.index()]
            .get(i as usize)
            .copied()
            .unwrap_or(false)
    }

    pub fn place_blind(&self, f: FuncId, i: u32) -> bool {
        self.blind[f.index()]
            .get(i as usize)
            .copied()
            .unwrap_or(false)
    }

    pub fn roles(&self, m: &Module, f: FuncId) -> Vec<Option<Role>> {
        m.functions[f.index()]
            .body
            .as_ref()
            .map_or_else(Vec::new, |body| self.body_roles(m, f, body))
    }

    pub fn body_roles(&self, m: &Module, f: FuncId, body: &Body) -> Vec<Option<Role>> {
        let s = body_shape(m, &m.functions[f.index()], body);
        let sig = &m.signatures[m.functions[f.index()].signature.index()];
        let viewed = |r: Root| {
            matches!(r, Root::Param(i) if matches!(
                sig.params.get(i as usize),
                Some(Param::Address { loan: Loan::View, .. })
            ))
        };
        let mut lent: Vec<(Root, Option<Root>)> = Vec::new();
        for inst in &body.insts {
            if let Inst::Copy {
                to,
                from,
                transfer: Transfer::Lend,
                ..
            } = *inst
                && let Some(Loc::Carrier(t, o)) = s.locs[to.index()]
            {
                let src = match s.locs[from.index()] {
                    Some(Loc::Carrier(r, 0)) if o == 0 => Some(r),
                    _ => None,
                };
                match lent.iter_mut().find(|(r, _)| *r == t) {
                    Some((_, x)) if *x != src => *x = None,
                    Some(_) => {}
                    None => lent.push((t, src)),
                }
            }
        }
        let source = |mut r: Root| {
            for _ in 0..=lent.len() {
                match lent.iter().find(|(t, _)| *t == r) {
                    Some(&(_, x)) => r = x?,
                    None => return Some(r),
                }
            }
            None
        };
        s.locs
            .iter()
            .map(|l| {
                l.and_then(|l| match l {
                    Loc::Buffer(root) => Some(Loc::Buffer(source(root)?)),
                    l => Some(l),
                })
                .and_then(|l| match l {
                    Loc::Carrier(root, _) if viewed(root) => None,
                    l => Some(l),
                })
                .map(|l| match l {
                    Loc::Buffer(root) if viewed(root) => Role::ViewBuffers,
                    Loc::Carrier(root, _) => Role::Carrier(root),
                    Loc::Buffer(Root::Param(i)) if self.sealed(f, i) => {
                        Role::Buffer(Root::Param(i))
                    }
                    Loc::Buffer(_) => Role::Buffers,
                })
            })
            .collect()
    }
}

impl Derive<'_> {
    fn loc(&mut self, a: AddressId) -> Option<Loc> {
        match self.memo[a.index()] {
            Memo::Done(l) => return l,
            Memo::Busy => return None,
            Memo::Todo => {}
        }
        self.memo[a.index()] = Memo::Busy;
        let l = self.compute(a);
        self.memo[a.index()] = Memo::Done(l);
        l
    }

    fn compute(&mut self, a: AddressId) -> Option<Loc> {
        let info = &self.b.addresses[a.index()];
        let mut l = match info.base {
            AddressBase::Slot(s) => match self.b.slots[s.index()] {
                PlaceTy::Declared(t) if carrier(self.m, t) => Loc::Carrier(Root::Slot(s), 0),
                _ => return None,
            },
            AddressBase::Address(x) => self.loc(x)?,
            AddressBase::Value(v) => self.value(v)?,
        };
        for step in info.steps.get(&self.b.pools.steps)? {
            l = match (l, *step) {
                (Loc::Carrier(r, o), Step::Field(0)) => Loc::Carrier(r, o),
                (Loc::Carrier(r, o), Step::Byte(n)) => {
                    Loc::Carrier(r, o.checked_add(self.constant(n)?)?)
                }
                (Loc::Carrier(r, o), Step::Seq(w)) => Loc::Carrier(r, o.checked_add(w.offset())?),
                (Loc::Carrier(r, 0), Step::Deref) => Loc::Buffer(r),
                (Loc::Buffer(r), Step::Index(_) | Step::Byte(_) | Step::Field(_)) => Loc::Buffer(r),
                _ => return None,
            };
        }
        match l {
            Loc::Carrier(_, o) => {
                let n = match info.ty {
                    PlaceTy::Value(Ty::Scalar(s)) => s.size(),
                    PlaceTy::Value(Ty::Ptr(_)) => POINTER,
                    PlaceTy::Value(Ty::Vector(v)) => v.size(),
                    PlaceTy::Declared(t) if carrier(self.m, t) => SEQ_CARRIER,
                    PlaceTy::Declared(_) => return None,
                };
                (o.checked_add(n)? <= SEQ_CARRIER).then_some(l)
            }
            Loc::Buffer(_) => Some(l),
        }
    }

    fn value(&mut self, v: ValueId) -> Option<Loc> {
        match self.defs[v.index()] {
            Def::Root(r) => Some(Loc::Carrier(r, 0)),
            Def::Pointer(x) => self.loc(x),
            Def::Read(x) | Def::Grown(x) => match self.loc(x)? {
                Loc::Carrier(r, 0) => Some(Loc::Buffer(r)),
                _ => None,
            },
            Def::Other | Def::Const(_) | Def::Fresh => None,
        }
    }

    fn constant(&self, v: ValueId) -> Option<u64> {
        match self.defs[v.index()] {
            Def::Const(c) => Some(c),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Use {
    Block,
    Compare,
    Other,
}

struct Seal<'a> {
    m: &'a Module,
    b: &'a Body,
    defs: &'a [Def],
    locs: &'a [Option<Loc>],
    reach: Vec<Option<(Root, bool)>>,
    installed: Vec<Option<Root>>,
    open: Vec<bool>,
    facts: &'a Facts,
    exposed: Vec<bool>,
}

impl<'a> Seal<'a> {
    fn new(
        m: &'a Module,
        b: &'a Body,
        defs: &'a [Def],
        locs: &'a [Option<Loc>],
        facts: &'a Facts,
    ) -> Self {
        let mut s = Seal {
            m,
            b,
            defs,
            locs,
            reach: Vec::new(),
            installed: vec![None; b.values.len()],
            open: Vec::new(),
            facts,
            exposed: Vec::new(),
        };
        for a in 0..b.addresses.len() {
            let info = &b.addresses[a];
            let r = match info.base {
                AddressBase::Slot(_) => None,
                AddressBase::Address(x) => s.reach.get(x.index()).copied().flatten(),
                AddressBase::Value(v) => s.value(v),
            };
            let deref = info
                .steps
                .get(&b.pools.steps)
                .is_some_and(|steps| steps.contains(&Step::Deref));
            s.reach
                .push(r.map(|(root, buffer)| (root, buffer || deref)));
        }
        s
    }

    fn value(&self, v: ValueId) -> Option<(Root, bool)> {
        let at = |x: AddressId| self.reach.get(x.index()).copied().flatten();
        match self.defs[v.index()] {
            Def::Root(r) => Some((r, false)),
            Def::Pointer(x) => at(x),
            Def::Read(x) => match (at(x), self.locs[x.index()]) {
                (Some((r, false)), Some(Loc::Carrier(_, 0))) => Some((r, true)),
                (Some((r, false)), _) => Some((r, false)),
                (Some((_, true)) | None, _) => None,
            },
            Def::Fresh => self.installed[v.index()].map(|r| (r, true)),
            Def::Grown(x) => at(x).map(|(r, _)| (r, true)),
            Def::Other | Def::Const(_) => None,
        }
    }

    fn unseal(&mut self, r: Root) {
        if let Root::Param(i) = r
            && let Some(o) = self.open.get_mut(i as usize)
        {
            *o = true;
        }
    }

    fn expose(&mut self, r: Root) {
        if let Root::Param(i) = r
            && let Some(o) = self.exposed.get_mut(i as usize)
        {
            *o = true;
        }
    }

    fn facts(mut self, params: usize, observe_return: bool) -> (Vec<bool>, Vec<bool>) {
        self.open = vec![false; params];
        self.exposed = vec![false; params];
        let b = self.b;
        for inst in &b.insts {
            if let Inst::Store { address, value } = *inst
                && let Some(Loc::Carrier(r, 0)) = self.locs[address.index()]
            {
                match (self.defs[value.index()], self.installed[value.index()]) {
                    (Def::Fresh, None) => self.installed[value.index()] = Some(r),
                    (Def::Fresh, Some(r2)) if r2 == r => {}
                    (Def::Fresh, Some(r2)) => {
                        self.unseal(r);
                        self.unseal(r2);
                    }
                    _ => self.unseal(r),
                }
            }
        }
        for a in 0..b.addresses.len() {
            if let Some((r, false)) = self.reach[a]
                && !matches!(self.locs[a], Some(Loc::Carrier(..)))
            {
                self.unseal(r);
            }
        }
        for inst in &b.insts {
            self.inst(inst);
        }
        for t in &b.terminators {
            match t {
                Terminator::Branch { condition: v, .. } | Terminator::Switch { value: v, .. } => {
                    self.used(*v, Use::Other)
                }
                Terminator::Return(vs) => {
                    if !observe_return {
                        continue;
                    }
                    for v in vs.get(&b.pools.values).unwrap_or(&[]) {
                        self.used(*v, Use::Other);
                    }
                }
                Terminator::Raise {
                    cause:
                        RaiseCause::Capacity {
                            requested,
                            available,
                        },
                    ..
                } => {
                    self.used(*requested, Use::Other);
                    self.used(*available, Use::Other);
                }
                Terminator::Jump(_)
                | Terminator::Unreachable
                | Terminator::Raise { .. }
                | Terminator::Propagate => {}
            }
        }
        for e in &b.edges {
            for v in e.args.get(&b.pools.values).unwrap_or(&[]) {
                self.used(*v, Use::Other);
            }
        }
        (
            self.open.iter().map(|o| !o).collect(),
            self.exposed.iter().map(|o| !o).collect(),
        )
    }

    fn used(&mut self, v: ValueId, how: Use) {
        if let Some((r, buffer)) = self.value(v) {
            if !buffer {
                self.expose(r);
            }
            if !(how == Use::Compare || (how == Use::Block && buffer)) {
                self.unseal(r);
            }
        }
    }

    fn lend(&mut self, a: AddressId, callee: Callee, sig: &crate::Signature, p: usize) {
        let Some((r, false)) = self.reach[a.index()] else {
            return;
        };
        let whole = matches!(self.locs[a.index()], Some(Loc::Carrier(r2, 0)) if r2 == r)
            && matches!(self.b.addresses[a.index()].ty, PlaceTy::Declared(t) if carrier(self.m, t));
        let (view, kept) = match sig.params.get(p) {
            Some(Param::Address { loan, place }) => (
                *loan == Loan::View,
                matches!(place, PlaceTy::Declared(t) if carrier(self.m, *t)),
            ),
            _ => (false, false),
        };
        let at = match callee {
            Callee::Direct(g) if whole && kept => Some((g, p as u32)),
            _ => None,
        };
        if !at.is_some_and(|(g, p)| self.facts.place_blind(g, p)) {
            self.expose(r);
        }
        if !view && !at.is_some_and(|(g, p)| self.facts.sealed(g, p)) {
            self.unseal(r);
        }
    }

    fn whole(&mut self, a: AddressId) {
        if let Some((r, false)) = self.reach[a.index()] {
            self.unseal(r);
        }
    }

    fn inst(&mut self, inst: &Inst) {
        let b = self.b;
        match *inst {
            Inst::Store { address, value } => {
                match (self.locs[address.index()], self.installed[value.index()]) {
                    (Some(Loc::Carrier(r, 0)), Some(r2)) if r == r2 => {}
                    _ => self.used(value, Use::Other),
                }
            }
            Inst::Simd {
                op, first, second, ..
            } => {
                if !matches!(op, crate::SimdOp::From | crate::SimdOp::Lanes) {
                    self.used(first, Use::Other);
                }
                if let Some(v) = second {
                    self.used(v, Use::Other);
                }
            }
            Inst::PutLanes { to, vector, count } => {
                self.whole(to);
                self.used(vector, Use::Other);
                self.used(count, Use::Other);
            }
            Inst::Compare { left, right, .. } => {
                self.used(left, Use::Compare);
                self.used(right, Use::Compare);
            }
            Inst::Free { block, charge } => {
                self.used(block, Use::Block);
                self.used(charge, Use::Other);
            }
            Inst::FrameAdmit {
                charge, overflow, ..
            } => {
                self.used(charge, Use::Other);
                if let Some(v) = overflow {
                    self.used(v, Use::Other);
                }
            }
            Inst::FrameActive { .. } | Inst::FrameRefund { .. } => {}
            Inst::PromoteFrame { carrier } => self.whole(carrier),
            Inst::Alloc {
                region_entry,
                place,
                charge,
                size,
                ..
            } => {
                if let Some(v) = region_entry {
                    self.used(v, Use::Other);
                }
                match place {
                    AllocPlace::Like(v) => self.used(v, Use::Block),
                    AllocPlace::Region(v)
                    | AllocPlace::ByteTail(v)
                    | AllocPlace::FilePartner(v) => self.used(v, Use::Other),
                    AllocPlace::LentFrame(a) => self.whole(a),
                    AllocPlace::Current
                    | AllocPlace::PrivateBytes
                    | AllocPlace::ByteHead
                    | AllocPlace::FileBuffer
                    | AllocPlace::ConstantCharge => {}
                }
                self.used(charge, Use::Other);
                self.used(size.value(), Use::Other);
            }
            Inst::Grow {
                charge,
                overflow,
                capacity,
                moved,
                refund,
                ..
            } => {
                for v in [charge, capacity, moved, refund]
                    .into_iter()
                    .chain(overflow)
                {
                    self.used(v, Use::Other);
                }
            }
            Inst::Prefetch { offset, .. } => self.used(offset, Use::Other),
            Inst::Copy { to, from, len, .. } | Inst::Move { to, from, len } => {
                self.whole(to);
                self.whole(from);
                if let Some(v) = len.value() {
                    self.used(v, Use::Other);
                }
            }
            Inst::Call { call } => {
                let site = &b.calls[call.index()];
                let sig = &self.m.signatures[site.signature.index()];
                match site.callee {
                    crate::Callee::Indirect(v) | crate::Callee::PackExport(v) => {
                        self.used(v, Use::Other);
                    }
                    crate::Callee::Closure(a) => self.whole(a),
                    crate::Callee::Direct(_) | crate::Callee::Runtime(_) => {}
                }
                let skip = usize::from(sig.dest.is_some());
                let param_skip = usize::from(matches!(site.callee, crate::Callee::Closure(_)));
                for (i, arg) in site
                    .args
                    .get(&b.pools.args)
                    .unwrap_or(&[])
                    .iter()
                    .enumerate()
                {
                    match *arg {
                        Arg::Value(v) => self.used(v, Use::Other),
                        Arg::Address(a) if i < skip => self.whole(a),
                        Arg::Address(a) => self.lend(a, site.callee, sig, i - skip + param_skip),
                    }
                }
            }
            Inst::Drop { address, .. }
            | Inst::Case { address, .. }
            | Inst::SetCase { address, .. } => self.whole(address),
            Inst::SeqPush {
                carrier: x,
                from: y,
            }
            | Inst::SeqPop { carrier: x, to: y }
            | Inst::Exchange { a: x, b: y } => {
                self.whole(x);
                self.whole(y);
            }
            Inst::SeqTruncate { carrier, to, .. } => {
                self.whole(carrier);
                self.used(to, Use::Other);
            }
            Inst::SimdExtract { operand, .. }
            | Inst::Unary { operand, .. }
            | Inst::CompactWidth { word: operand, .. }
            | Inst::Convert { operand, .. }
            | Inst::ScalarUnary { operand, .. } => self.used(operand, Use::Other),
            Inst::SimdShuffle { left, right, .. }
            | Inst::Binary { left, right, .. }
            | Inst::IntArith { left, right, .. } => {
                self.used(left, Use::Other);
                self.used(right, Use::Other);
            }
            Inst::SimdTernary {
                left,
                right,
                third: addend,
                ..
            }
            | Inst::MulAdd {
                left,
                right,
                addend,
                ..
            } => {
                self.used(left, Use::Other);
                self.used(right, Use::Other);
                self.used(addend, Use::Other);
            }
            Inst::UpdateMask { mask, .. } => self.used(mask, Use::Other),
            Inst::RegionClose { region } => self.used(region, Use::Other),
            Inst::Trim {
                block,
                region,
                entry,
                previous,
                charge,
            } => {
                for v in [block, region, entry, previous, charge] {
                    self.used(v, Use::Other);
                }
            }
            Inst::LimitEnter { bytes, .. } => self.used(bytes, Use::Other),
            Inst::Share { node, .. }
            | Inst::Release { node, .. }
            | Inst::TryUnwrap { node, .. } => self.used(node, Use::Other),
            Inst::Closure { to, code, env } => {
                self.whole(to);
                self.used(code, Use::Other);
                self.used(env, Use::Other);
            }
            Inst::Carrier { to, kind } => {
                self.whole(to);
                match kind {
                    crate::CarrierKind::Empty
                    | crate::CarrierKind::MapStrongEmpty
                    | crate::CarrierKind::Static { .. }
                    | crate::CarrierKind::StaticLocator { .. }
                    | crate::CarrierKind::StaticComputed { .. } => {}
                    crate::CarrierKind::Block {
                        block,
                        len,
                        capacity,
                    } => {
                        self.used(block, Use::Other);
                        self.used(len, Use::Other);
                        self.used(capacity, Use::Other);
                    }
                    crate::CarrierKind::Slice { from, lo, hi } => {
                        self.whole(from);
                        self.used(lo, Use::Other);
                        self.used(hi, Use::Other);
                    }
                    crate::CarrierKind::Column { from, .. }
                    | crate::CarrierKind::MapGroups { from }
                    | crate::CarrierKind::LocatorWindow { from }
                    | crate::CarrierKind::FrozenView { from } => self.whole(from),
                    crate::CarrierKind::DescriptorIdentity { descriptor }
                    | crate::CarrierKind::DescriptorRevision { descriptor } => {
                        self.used(descriptor, Use::Other);
                    }
                    crate::CarrierKind::Frame {
                        storage,
                        len,
                        capacity,
                    } => {
                        self.whole(storage);
                        self.used(len, Use::Other);
                        self.used(capacity, Use::Other);
                    }
                }
            }
            Inst::Const { .. }
            | Inst::LayoutConst { .. }
            | Inst::ReadStatic { .. }
            | Inst::FunctionRef { .. }
            | Inst::DescriptorRef { .. }
            | Inst::Address { .. }
            | Inst::Read { .. }
            | Inst::Pointer { .. }
            | Inst::StorageLive { .. }
            | Inst::StorageDead { .. }
            | Inst::RegionOpen { .. }
            | Inst::BuiltinUse { .. }
            | Inst::LoopIteration
            | Inst::LimitExit
            | Inst::Step { .. }
            | Inst::StackCheck { .. } => {}
        }
    }
}

mod carrier;
pub use carrier::carrier;
mod returned;
mod shape;
use shape::{Shape, body_shape, shape};
