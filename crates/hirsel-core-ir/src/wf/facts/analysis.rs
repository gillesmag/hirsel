//! Per-body analysis metadata, branch refinement, memory kills, and transfer functions.

use super::*;

/// A closed instruction's carrier capacity and length terms, kept across its write kill.
type Kept = (Option<BTreeSet<Term>>, Option<BTreeSet<Term>>);

/// Precomputed body metadata for the facts pass.
pub(super) struct Analysis<'a> {
    pub(super) preop: bool,
    pub(super) m: &'a Module,
    pub(super) b: &'a Body,
    pub(super) ats: &'a [Walked],
    pub(super) recipes: &'a [RecipeRow],
    /// Coarse may-alias place `Pl` for each address (static-carrier may-facts and ranged kills).
    pub(super) addr_pl: Vec<Pl>,
    /// As `addr_pl`, keeping the element an `index` or `element` step reaches
    /// ([`exact_step`]): the keys of must-facts (`cases`, `case_vals`, `carrier_words`,
    /// `pending_grow`, and `StorageAccess`).
    pub(super) exact_pl: Vec<Pl>,
    /// Storage accesses along each address's walk.
    pub(super) addr_storage: Vec<AddrStorage>,
    /// For `Inst::Pointer { result, address }`, records `address`.
    pub(super) ptr_source: Vec<Option<AddressId>>,
    /// For `v = x * k` or `v = x << shift` with constant `k`, records `(x, k)`.
    pub(super) mul_const: Vec<Option<(ValueId, u64)>>,
    /// For `RtOp::StaticString(_, req_len) -> (ptr, cap_res)`, records `ptr.0 -> (req_len, cap_res)`.
    pub(super) static_string_res: BTreeMap<u32, (Term, ValueId)>,
    /// Slot privacy: `true` when slot `s`'s address never leaves the body (§4.2).
    pub(super) slot_private: Vec<bool>,
    /// Entry address parameters (`Param::Address`, `dest`): exclusive if `dest` or `mut`.
    pub(super) addr_param_roots: BTreeMap<usize, bool>,
    /// Constant `u64` / integer values from `Inst::Const` (for fast step checks).
    pub(super) init_consts: Vec<Option<u64>>,
    /// Null pointer constants (`Const { bits: 0 }` of `Ty::Ptr`).
    pub(super) null_consts: Vec<bool>,
    pub(super) bool_exprs: Vec<Option<BoolExpr>>,
    pub(super) adds: Vec<AddDef>,
    pub(super) subs: Vec<SubDef>,
    /// For each type `t`, whether `t` is a variant and its case count.
    pub(super) variant_cases: Vec<Option<u32>>,
}

impl<'a> Analysis<'a> {
    pub(super) fn new(
        m: &'a Module,
        sig: &Signature,
        b: &'a Body,
        ats: &'a [Walked],
        roots: &Roots,
        recipes: &'a [RecipeRow],
        scratch: &Debit<'_>,
    ) -> Result<Self, Error> {
        let mut init_consts = Vec::new();
        scratch.reserve(&mut init_consts, b.values.len())?;
        init_consts.resize(b.values.len(), None);
        let mut null_consts = Vec::new();
        scratch.reserve(&mut null_consts, b.values.len())?;
        null_consts.resize(b.values.len(), false);
        let mut bool_exprs = Vec::new();
        scratch.reserve(&mut bool_exprs, b.values.len())?;
        bool_exprs.resize(b.values.len(), None);
        let mut ptr_source = Vec::new();
        scratch.reserve(&mut ptr_source, b.values.len())?;
        ptr_source.resize(b.values.len(), None);
        let mut mul_const = Vec::new();
        scratch.reserve(&mut mul_const, b.values.len())?;
        mul_const.resize(b.values.len(), None);
        let mut static_string_res = BTreeMap::new();
        let mut adds = Vec::new();
        let mut subs = Vec::new();

        for inst in &b.insts {
            scratch.check()?;
            match *inst {
                Inst::Pointer { result, address } => {
                    ptr_source[result.index()] = Some(address);
                }
                Inst::Call { call } => {
                    let site = &b.calls[call.index()];
                    if site.callee == Callee::Runtime(RtOp::StaticString) {
                        let args = site.args.get(&b.pools.args).unwrap_or_default();
                        let results = site.results.get(&b.pools.values).unwrap_or_default();
                        if let (Some(&Arg::Value(req_len)), Some(&ptr), Some(&cap_res)) =
                            (args.get(1), results.first(), results.get(1))
                        {
                            let req_term = init_consts[req_len.index()]
                                .map_or(Term::Val(req_len.0), Term::Const);
                            static_string_res.insert(ptr.0, (req_term, cap_res));
                        }
                    }
                }
                Inst::Const { result, bits } => {
                    let ty = b.values[result.index()];
                    if ty.int().is_some() {
                        init_consts[result.index()] = Some(bits);
                    } else if matches!(ty, Ty::Ptr(_)) && bits == 0 {
                        null_consts[result.index()] = true;
                    }
                }
                Inst::LayoutConst {
                    result,
                    query: ref query @ LayoutQuery::FrameCapacity(_),
                } => {
                    init_consts[result.index()] = Some(query.native(&m.types, recipes));
                }
                Inst::Compare {
                    result,
                    op,
                    left,
                    right,
                } => {
                    bool_exprs[result.index()] = Some(BoolExpr::Cmp { op, left, right });
                }
                Inst::Unary {
                    result,
                    op: UnaryOp::Not,
                    operand,
                    ..
                } => {
                    bool_exprs[result.index()] = Some(BoolExpr::Not(operand));
                }
                Inst::Binary {
                    result,
                    op: BinaryOp::BitAnd,
                    left,
                    right,
                    ..
                } if b.values[result.index()] == Ty::Scalar(Scalar::Bool) => {
                    bool_exprs[result.index()] = Some(BoolExpr::And(left, right));
                }
                Inst::Binary {
                    result,
                    op: BinaryOp::BitOr,
                    left,
                    right,
                    ..
                } if b.values[result.index()] == Ty::Scalar(Scalar::Bool) => {
                    bool_exprs[result.index()] = Some(BoolExpr::Or(left, right));
                }
                Inst::Binary {
                    result,
                    op: BinaryOp::Add,
                    left,
                    right,
                    ..
                } if b.values[result.index()] == Ty::Scalar(Scalar::U64) => {
                    scratch.reserve(&mut adds, 1)?;
                    adds.push(AddDef {
                        result: result.0,
                        left: Term::Val(left.0),
                        right: Term::Val(right.0),
                        always_no_wrap: true,
                    });
                }
                Inst::Binary {
                    result,
                    op: BinaryOp::Sub,
                    left,
                    right,
                    ..
                } if b.values[result.index()] == Ty::Scalar(Scalar::U64) => {
                    scratch.reserve(&mut subs, 1)?;
                    subs.push(SubDef {
                        result: result.0,
                        left: Term::Val(left.0),
                        right: Term::Val(right.0),
                    });
                }
                Inst::IntArith {
                    result,
                    flag,
                    op: ArithOp::Add,
                    mode: ArithMode::Wrapping | ArithMode::Checked,
                    left,
                    right,
                } if b.values[result.index()] == Ty::Scalar(Scalar::U64) => {
                    scratch.reserve(&mut adds, 1)?;
                    adds.push(AddDef {
                        result: result.0,
                        left: Term::Val(left.0),
                        right: Term::Val(right.0),
                        always_no_wrap: false,
                    });
                    if let Some(f) = flag {
                        bool_exprs[f.index()] = Some(BoolExpr::CheckedOverflow {
                            op: ArithOp::Add,
                            left,
                            right,
                            result,
                        });
                    }
                }
                Inst::IntArith {
                    result,
                    flag,
                    op: ArithOp::Sub,
                    mode: ArithMode::Wrapping | ArithMode::Checked,
                    left,
                    right,
                } if b.values[result.index()] == Ty::Scalar(Scalar::U64) => {
                    scratch.reserve(&mut subs, 1)?;
                    subs.push(SubDef {
                        result: result.0,
                        left: Term::Val(left.0),
                        right: Term::Val(right.0),
                    });
                    if let Some(f) = flag {
                        bool_exprs[f.index()] = Some(BoolExpr::CheckedOverflow {
                            op: ArithOp::Sub,
                            left,
                            right,
                            result,
                        });
                    }
                }
                _ => {}
            }
        }

        // Canonicalize constant operands inside AddDef / SubDef, and record mul/shl by constant.
        for inst in &b.insts {
            match *inst {
                Inst::Binary {
                    result,
                    op: BinaryOp::Mul,
                    left,
                    right,
                    ..
                }
                | Inst::IntArith {
                    result,
                    op: ArithOp::Mul,
                    left,
                    right,
                    ..
                } if b.values[result.index()] == Ty::Scalar(Scalar::U64) => {
                    if let Some(k) = init_consts[right.index()] {
                        mul_const[result.index()] = Some((left, k));
                    } else if let Some(k) = init_consts[left.index()] {
                        mul_const[result.index()] = Some((right, k));
                    }
                }
                Inst::Binary {
                    result,
                    op: BinaryOp::Shl,
                    left,
                    right,
                    ..
                } if b.values[result.index()] == Ty::Scalar(Scalar::U64) => {
                    if let Some(shift) = init_consts[right.index()]
                        && shift < 64
                    {
                        mul_const[result.index()] = Some((left, 1u64 << shift));
                    }
                }
                _ => {}
            }
        }
        for (_, (req_term, _)) in static_string_res.iter_mut() {
            if let Term::Val(v) = *req_term
                && let Some(k) = init_consts[v as usize]
            {
                *req_term = Term::Const(k);
            }
        }
        for a in &mut adds {
            if let Term::Val(v) = a.left
                && let Some(k) = init_consts[v as usize]
            {
                a.left = Term::Const(k);
            }
            if let Term::Val(v) = a.right
                && let Some(k) = init_consts[v as usize]
            {
                a.right = Term::Const(k);
            }
        }
        for s in &mut subs {
            if let Term::Val(v) = s.left
                && let Some(k) = init_consts[v as usize]
            {
                s.left = Term::Const(k);
            }
            if let Term::Val(v) = s.right
                && let Some(k) = init_consts[v as usize]
            {
                s.right = Term::Const(k);
            }
        }

        // Compute `Pl` and storage accesses for each address.
        let mut addr_pl = Vec::new();
        scratch.reserve(&mut addr_pl, b.addresses.len())?;
        for i in 0..b.addresses.len() {
            scratch.check()?;
            let a = AddressId(i as u32);
            addr_pl.push(build_pl(m, b, ats, roots, a, None));
        }
        let mut exact_pl = Vec::new();
        scratch.reserve(&mut exact_pl, b.addresses.len())?;
        for i in 0..b.addresses.len() {
            scratch.check()?;
            let a = AddressId(i as u32);
            exact_pl.push(build_pl(m, b, ats, roots, a, Some(&init_consts)));
        }
        let addr_storage =
            compute_addr_storage(m, b, ats, &exact_pl, &init_consts, recipes, scratch)?;

        // Compute entry address-parameter roots (including `dest`).
        let mut addr_param_roots = BTreeMap::new();
        let entry_vals = b
            .blocks
            .first()
            .and_then(|k| k.params.get(&b.pools.values))
            .unwrap_or_default();
        let mut ei = 0;
        if sig.dest.is_some() {
            if let Some(&v) = entry_vals.get(ei) {
                addr_param_roots.insert(b.slots.len() + v.index(), true);
            }
            ei += 1;
        }
        for p in &sig.params {
            if let Param::Address { loan, .. } = *p
                && let Some(&v) = entry_vals.get(ei)
            {
                addr_param_roots.insert(b.slots.len() + v.index(), loan == Loan::Mut);
            }
            ei += 1;
        }

        // Compute private slots (§4.2): a slot is private when its address never leaves the body
        // via a stored/passed/returned `pointer` result or a `mut`/`take`/`dest` address argument.
        let slot_private = compute_private_slots(m, b, &addr_pl, scratch)?;

        let variant_cases = m
            .types
            .iter()
            .map(|r| match (&r.body, r.repr) {
                (RowBody::Variant(cs), rep) if !matches!(rep, Repr::Compact(_)) => {
                    Some(cs.len() as u32)
                }
                _ => None,
            })
            .collect();

        Ok(Self {
            preop: false,
            m,
            b,
            ats,
            recipes,
            addr_pl,
            exact_pl,
            addr_storage,
            ptr_source,
            mul_const,
            static_string_res,
            slot_private,
            addr_param_roots,
            init_consts,
            null_consts,
            bool_exprs,
            adds,
            subs,
            variant_cases,
        })
    }

    pub(super) fn is_private(&self, pl: &Pl) -> bool {
        pl.root < self.b.slots.len()
            && self.slot_private[pl.root]
            && !pl.steps.iter().any(|&(k, ..)| matches!(k, 6 | 7))
    }

    pub(super) fn is_direct_slot_or_param(&self, pl: &Pl) -> bool {
        (pl.root < self.b.slots.len() || self.addr_param_roots.contains_key(&pl.root))
            && !pl.steps.iter().any(|&(k, ..)| matches!(k, 6 | 7))
    }

    pub(super) fn apply_bool(&self, st: &mut State, cond: ValueId, truth: bool, depth: u8) {
        if depth == 0 {
            return;
        }
        let Some(expr) = self.bool_exprs[cond.index()] else {
            return;
        };
        if self.preop && matches!(expr, BoolExpr::CheckedOverflow { .. }) {
            st.val.add_const(cond.0, u64::from(truth));
        }
        match expr {
            BoolExpr::Not(inner) => self.apply_bool(st, inner, !truth, depth - 1),
            BoolExpr::And(a, b) => {
                if truth {
                    self.apply_bool(st, a, true, depth - 1);
                    self.apply_bool(st, b, true, depth - 1);
                }
            }
            BoolExpr::Or(a, b) => {
                if !truth {
                    self.apply_bool(st, a, false, depth - 1);
                    self.apply_bool(st, b, false, depth - 1);
                }
            }
            BoolExpr::CheckedOverflow {
                op: ArithOp::Add,
                left,
                right,
                result,
            } => {
                if !truth {
                    let l = self.term_of(left);
                    let r = self.term_of(right);
                    st.val.no_wrap_add.insert((result.0, l, r));
                    st.val.range_in.insert((l, r, Term::Val(result.0)));
                    st.val.add_le(l, Term::Val(result.0));
                    st.val.add_le(r, Term::Val(result.0));
                }
            }
            BoolExpr::CheckedOverflow {
                op: ArithOp::Sub,
                left,
                right,
                ..
            } => {
                if !truth {
                    st.val.add_le(self.term_of(right), self.term_of(left));
                }
            }
            BoolExpr::CheckedOverflow { .. } => {}
            BoolExpr::Cmp { op, left, right } => {
                let op = if truth { op } else { negate_cmp(op) };
                let ty = self.b.values[left.index()];
                match ty {
                    Ty::Ptr(_) => {
                        if op == CompareOp::Ne {
                            let non_null_v = if self.null_consts[right.index()] {
                                Some(left.0)
                            } else if self.null_consts[left.index()] {
                                Some(right.0)
                            } else {
                                None
                            };
                            if let Some(v) = non_null_v {
                                st.val.non_null.insert(v);
                                st.mem.static_carriers.retain(|_, o| o.grown != Some(v));
                                if let Some((c_pl, cap)) = st.mem.pending_grow.remove(&v) {
                                    let mut set = BTreeSet::new();
                                    set.insert(cap);
                                    st.mem.carrier_words.insert((c_pl, CarrierWord::Cap), set);
                                }
                            }
                        }
                    }
                    Ty::Scalar(Scalar::U8 | Scalar::U16 | Scalar::U32 | Scalar::U64) => {
                        let a = self.term_of(left);
                        let b = self.term_of(right);
                        match op {
                            CompareOp::Lt => st.val.add_lt(a, b),
                            CompareOp::Le => st.val.add_le(a, b),
                            CompareOp::Gt => st.val.add_lt(b, a),
                            CompareOp::Ge => st.val.add_le(b, a),
                            CompareOp::Eq => st.val.add_eq(a, b),
                            CompareOp::Ne => {
                                st.val.add_ne(a, b);
                                if st.val.canon(a) == Term::Const(0) {
                                    st.val.add_lt(Term::Const(0), b);
                                } else if st.val.canon(b) == Term::Const(0) {
                                    st.val.add_lt(Term::Const(0), a);
                                }
                            }
                        }
                    }
                    t if t.int().is_some() => {
                        let a = self.term_of(left);
                        let b = self.term_of(right);
                        match op {
                            CompareOp::Eq => st.val.add_eq(a, b),
                            CompareOp::Ne => st.val.add_ne(a, b),
                            _ => {}
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    pub(super) fn term_of(&self, v: ValueId) -> Term {
        self.init_consts[v.index()].map_or(Term::Val(v.0), Term::Const)
    }

    /// The capacity and length terms a closed instruction's carrier holds before it runs.
    fn carrier_kept(&self, st: &State, carrier: AddressId) -> Kept {
        let c_pl = &self.exact_pl[carrier.index()];
        let word = |w| st.mem.carrier_words.get(&(c_pl.clone(), w)).cloned();
        (word(CarrierWord::Cap), word(CarrierWord::Len))
    }

    /// Reinstates a closed instruction's carrier words after its write kill.
    fn carrier_set(
        &self,
        st: &mut State,
        carrier: AddressId,
        cap: Option<BTreeSet<Term>>,
        len: Option<BTreeSet<Term>>,
    ) {
        let c_pl = &self.exact_pl[carrier.index()];
        if c_pl.cut {
            return;
        }
        for (w, set) in [(CarrierWord::Cap, cap), (CarrierWord::Len, len)] {
            if let Some(set) = set.filter(|s| !s.is_empty()) {
                st.mem.carrier_words.insert((c_pl.clone(), w), set);
            }
        }
    }

    /// Keeps the capacity and steps a constant length by one (`SeqPush`, `SeqPop`).
    fn carrier_moved(
        &self,
        st: &mut State,
        carrier: AddressId,
        (cap, len): Kept,
        step: impl Fn(u64) -> Option<u64>,
    ) {
        let len = len.map(|set| {
            set.iter()
                .filter_map(|&t| match st.val.canon(t) {
                    Term::Const(k) => step(k).map(Term::Const),
                    Term::Val(_) => None,
                })
                .collect()
        });
        self.carrier_set(st, carrier, cap, len);
    }

    pub(super) fn deduce_cases(&self, st: &mut State) {
        let cvs: Vec<(u32, Pl, TypeId)> = st
            .mem
            .case_vals
            .iter()
            .map(|(&v, (pl, ty))| (v, pl.clone(), *ty))
            .collect();
        for &(v, ref pl, ty) in &cvs {
            let Some(n_cases) = self.variant_cases[ty.index()] else {
                continue;
            };
            if let Some(&k) = st.val.consts.get(&v)
                && k < u64::from(n_cases)
            {
                st.mem.cases.insert(pl.clone(), (ty, k as u32));
                continue;
            }
            // If all cases except one are ruled out by `Ne`, deduce the remaining case.
            if n_cases > 0 && n_cases <= 64 {
                let mut remaining = None;
                let mut count_rem = 0u32;
                for c in 0..n_cases {
                    if !st.val.has_ne(Term::Val(v), Term::Const(u64::from(c))) {
                        remaining = Some(c);
                        count_rem += 1;
                        if count_rem > 1 {
                            break;
                        }
                    }
                }
                if count_rem == 1
                    && let Some(c) = remaining
                {
                    st.mem.cases.insert(pl.clone(), (ty, c));
                }
            }
        }
        self.deduce_live(st);
        // Equality between two `CaseVal`s propagates known cases.
        for &(v1, ref pl1, ty1) in &cvs {
            for &(v2, ref pl2, ty2) in &cvs {
                if v1 == v2 || ty1 != ty2 {
                    continue;
                }
                let pair = if v1 < v2 {
                    (Term::Val(v1), Term::Val(v2))
                } else {
                    (Term::Val(v2), Term::Val(v1))
                };
                if st.val.eq.contains(&pair) {
                    if let Some(&(_, k)) = st.mem.cases.get(pl1) {
                        st.mem.cases.insert(pl2.clone(), (ty2, k));
                    } else if let Some(&(_, k)) = st.mem.cases.get(pl2) {
                        st.mem.cases.insert(pl1.clone(), (ty1, k));
                    }
                }
            }
        }
    }

    pub(super) fn step_inst(&self, st: &mut State, inst: &Inst) {
        self.kill_cursors(st, inst);
        self.step_static(st, inst);
        match *inst {
            Inst::Const { result, bits } => {
                if self.b.values[result.index()].int().is_some() {
                    st.val.add_const(result.0, bits);
                }
            }
            Inst::LayoutConst {
                result,
                query: ref query @ LayoutQuery::FrameCapacity(_),
            } => {
                st.val
                    .add_const(result.0, query.native(&self.m.types, self.recipes));
            }
            Inst::Binary {
                result,
                op,
                left,
                right,
                ..
            } if self.b.values[result.index()] == Ty::Scalar(Scalar::U64) => {
                let (l, r, res) = (self.term_of(left), self.term_of(right), Term::Val(result.0));
                match op {
                    BinaryOp::Add => {
                        st.val.no_wrap_add.insert((result.0, l, r));
                        st.val.range_in.insert((l, r, res));
                        st.val.add_le(l, res);
                        st.val.add_le(r, res);
                    }
                    BinaryOp::Sub => {
                        st.val.add_le(r, l);
                        st.val.add_le(res, l);
                        st.val.range_in.insert((r, res, l));
                    }
                    BinaryOp::Min => {
                        st.val.add_le(res, l);
                        st.val.add_le(res, r);
                    }
                    BinaryOp::Max => {
                        st.val.add_le(l, res);
                        st.val.add_le(r, res);
                    }
                    BinaryOp::BitAnd => {
                        st.val.add_le(res, l);
                        st.val.add_le(res, r);
                    }
                    BinaryOp::Rem => {
                        st.val.add_lt(res, r);
                    }
                    BinaryOp::Shr => {
                        st.val.add_le(res, l);
                    }
                    _ => {}
                }
            }
            Inst::Read {
                result,
                address,
                mode: ReadMode::Bits | ReadMode::Take,
            } => {
                self.read_meta(st, address, result);
                let info = &self.b.addresses[address.index()];
                let steps = info.steps.get(&self.b.pools.steps).unwrap_or_default();
                if let Some(&Step::Seq(w @ (SeqWord::Len | SeqWord::Cap))) = steps.last() {
                    let c_pl = carrier_prefix(&self.exact_pl[address.index()]);
                    if !c_pl.cut {
                        let cw = match w {
                            SeqWord::Len => CarrierWord::Len,
                            SeqWord::Cap => CarrierWord::Cap,
                            SeqWord::Data => unreachable!("matched Len or Cap above"),
                        };
                        let read = Term::Val(result.0);
                        let set = st.mem.carrier_words.entry((c_pl.clone(), cw)).or_default();
                        for &existing in set.iter() {
                            st.val.add_eq(read, existing);
                        }
                        set.insert(read);
                        // An owning carrier's words move only through the closed length
                        // instructions, which keep `len ≤ cap` (§3.5).
                        if self.addr_storage[address.index()].word {
                            let other = match cw {
                                CarrierWord::Len => CarrierWord::Cap,
                                _ => CarrierWord::Len,
                            };
                            if let Some(&o) = st
                                .mem
                                .carrier_words
                                .get(&(c_pl, other))
                                .and_then(|s| s.iter().next())
                            {
                                match cw {
                                    CarrierWord::Len => st.val.add_le(read, o),
                                    _ => st.val.add_le(o, read),
                                }
                            }
                        }
                    }
                } else if self.b.values[result.index()] == Ty::Scalar(Scalar::U64) {
                    if let Some(root) = self.scalar_root(address, inst) {
                        let set = st.mem.slot_u64.entry(root).or_default();
                        for &existing in set.iter() {
                            st.val.add_eq(Term::Val(result.0), existing);
                        }
                        set.insert(Term::Val(result.0));
                    }
                }
            }
            Inst::Store { address, value } => {
                let was = self.meta_live(st, address);
                let info = &self.b.addresses[address.index()];
                let steps = info.steps.get(&self.b.pools.steps).unwrap_or_default();
                if let Some(&Step::Seq(w)) = steps.last() {
                    self.kill_write(st, address, WriteKind::SeqWord(w));
                    if let SeqWord::Len | SeqWord::Cap = w {
                        let c_pl = carrier_prefix(&self.exact_pl[address.index()]);
                        if !c_pl.cut {
                            let cw = match w {
                                SeqWord::Len => CarrierWord::Len,
                                SeqWord::Cap => CarrierWord::Cap,
                                SeqWord::Data => unreachable!("matched Len or Cap above"),
                            };
                            let mut set = BTreeSet::new();
                            set.insert(self.term_of(value));
                            st.mem.carrier_words.insert((c_pl, cw), set);
                        }
                    }
                } else {
                    self.kill_write(st, address, WriteKind::General);
                    let pl = &self.exact_pl[address.index()];
                    if !pl.cut
                        && pl.root < self.b.slots.len()
                        && self.slot_private[pl.root]
                        && pl.steps.is_empty()
                        && self.b.slots[pl.root] == PlaceTy::Value(Ty::Scalar(Scalar::U64))
                    {
                        let mut set = BTreeSet::new();
                        set.insert(self.term_of(value));
                        st.mem.slot_u64.insert(pl.root, set);
                    }
                    self.stored_meta(st, address, value, was);
                }
            }
            Inst::StorageLive { slot } | Inst::StorageDead { slot } => {
                st.mem.slot_u64.remove(&slot.index());
            }
            Inst::Case { result, address } => {
                if let PlaceTy::Declared(ty) = self.b.addresses[address.index()].ty {
                    let pl = self.exact_pl[address.index()].clone();
                    if !pl.cut {
                        if let Some(&(_, k)) = st.mem.cases.get(&pl) {
                            st.val.add_const(result.0, u64::from(k));
                        }
                        st.mem.case_vals.insert(result.0, (pl, ty));
                    }
                }
            }
            Inst::Convert {
                result,
                operand,
                mode: ConvertMode::Widen,
                ..
            } => {
                if let (Some((false, _)), Some((false, _))) = (
                    self.b.values[operand.index()].int(),
                    self.b.values[result.index()].int(),
                ) && let Some(cv) = st.mem.case_vals.get(&operand.0).cloned()
                {
                    st.mem.case_vals.insert(result.0, cv);
                }
            }
            Inst::SetCase { address, case } => {
                self.kill_write(st, address, WriteKind::General);
                if let PlaceTy::Declared(ty) = self.b.addresses[address.index()].ty {
                    let pl = self.exact_pl[address.index()].clone();
                    if !pl.cut {
                        st.mem.cases.insert(pl, (ty, case));
                    }
                }
            }
            Inst::Copy { to, len, .. } | Inst::Move { to, len, .. } => match len {
                CopyLen::Whole => self.kill_write(st, to, WriteKind::General),
                CopyLen::Elements(_) | CopyLen::Bytes(_) => self.kill_ranged_write(st, to),
            },
            Inst::PutLanes { to, .. } => self.kill_ranged_write(st, to),
            Inst::Drop { address, ty, .. } => {
                self.kill_write(st, address, WriteKind::General);
                if self
                    .recipes
                    .get(ty.index())
                    .and_then(|r| r.drop.as_ref())
                    .is_some_and(|d| d.finalizer.is_some())
                {
                    self.forget_shared(st);
                }
            }
            Inst::Closure { to: address, .. } | Inst::PromoteFrame { carrier: address } => {
                self.kill_write(st, address, WriteKind::General);
            }
            // A push or pop moves the length by one and keeps the capacity (§2.7).
            Inst::SeqPush { carrier, from } => {
                let kept = self.carrier_kept(st, carrier);
                self.kill_write(st, carrier, WriteKind::General);
                self.kill_write(st, from, WriteKind::General);
                self.carrier_moved(st, carrier, kept, |k| k.checked_add(1));
            }
            Inst::SeqPop { carrier, to } => {
                let kept = self.carrier_kept(st, carrier);
                self.kill_write(st, carrier, WriteKind::General);
                self.kill_write(st, to, WriteKind::General);
                self.carrier_moved(st, carrier, kept, |k| k.checked_sub(1));
            }
            Inst::Exchange { a, b } => {
                self.kill_write(st, a, WriteKind::General);
                self.kill_write(st, b, WriteKind::General);
            }
            // The cut elements' finalizers may write any place but a private one.
            Inst::SeqTruncate { carrier, to, .. } => {
                let kept = self.carrier_kept(st, carrier);
                self.kill_write(st, carrier, WriteKind::General);
                self.forget_shared(st);
                let c_pl = &self.exact_pl[carrier.index()];
                if !c_pl.cut && self.is_private(c_pl) {
                    let len = Some(BTreeSet::from([self.term_of(to)]));
                    self.carrier_set(st, carrier, kept.0, len);
                }
            }
            Inst::Alloc { result, size, .. } => {
                st.val
                    .alloc_bound
                    .insert(result.0, self.term_of(size.value()));
            }
            Inst::Grow {
                result,
                carrier,
                capacity,
                ..
            } => {
                self.kill_write(st, carrier, WriteKind::General);
                let c_pl = self.exact_pl[carrier.index()].clone();
                if !c_pl.cut {
                    st.mem
                        .pending_grow
                        .insert(result.0, (c_pl, self.term_of(capacity)));
                }
            }
            Inst::Carrier { to, kind } => {
                let from_word = match kind {
                    CarrierKind::Column { from, .. } => Some((from, CarrierWord::Len)),
                    CarrierKind::MapGroups { from } => Some((from, CarrierWord::Cap)),
                    _ => None,
                };
                let from_word = from_word.and_then(|(from, w)| {
                    let key = (self.exact_pl[from.index()].clone(), w);
                    st.mem.carrier_words.get(&key).cloned()
                });
                self.kill_write(st, to, WriteKind::General);
                let c_pl = self.exact_pl[to.index()].clone();
                if c_pl.cut {
                    return;
                }
                match kind {
                    CarrierKind::Empty => {
                        let mut len_set = BTreeSet::new();
                        len_set.insert(Term::Const(0));
                        st.mem
                            .carrier_words
                            .insert((c_pl, CarrierWord::Len), len_set);
                    }
                    CarrierKind::MapStrongEmpty => {
                        let mut z = BTreeSet::new();
                        z.insert(Term::Const(0));
                        st.mem
                            .carrier_words
                            .insert((c_pl.clone(), CarrierWord::Len), z.clone());
                        st.mem.carrier_words.insert((c_pl, CarrierWord::Cap), z);
                    }
                    CarrierKind::Block { len, capacity, .. }
                    | CarrierKind::Frame { len, capacity, .. } => {
                        let mut ls = BTreeSet::new();
                        ls.insert(self.term_of(len));
                        let mut cs = BTreeSet::new();
                        cs.insert(self.term_of(capacity));
                        st.mem
                            .carrier_words
                            .insert((c_pl.clone(), CarrierWord::Len), ls);
                        st.mem.carrier_words.insert((c_pl, CarrierWord::Cap), cs);
                    }
                    CarrierKind::Static { len, .. } => {
                        let mut ls = BTreeSet::new();
                        ls.insert(Term::Const(len));
                        let mut cs = BTreeSet::new();
                        cs.insert(Term::Const(0));
                        st.mem
                            .carrier_words
                            .insert((c_pl.clone(), CarrierWord::Len), ls);
                        st.mem.carrier_words.insert((c_pl, CarrierWord::Cap), cs);
                    }
                    CarrierKind::Column { .. } => {
                        if let Some(ls) = from_word {
                            st.mem
                                .carrier_words
                                .insert((c_pl.clone(), CarrierWord::Len), ls.clone());
                            st.mem.carrier_words.insert((c_pl, CarrierWord::Cap), ls);
                        }
                    }
                    CarrierKind::MapGroups { .. } => {
                        if let Some(caps) = from_word {
                            st.mem
                                .carrier_words
                                .insert((c_pl, CarrierWord::GroupCap), caps);
                        }
                    }
                    CarrierKind::Slice { lo, hi, .. } => {
                        let lo_t = st.val.canon(self.term_of(lo));
                        let hi_t = st.val.canon(self.term_of(hi));
                        let mut ls = BTreeSet::new();
                        if lo_t == Term::Const(0) {
                            ls.insert(hi_t);
                        }
                        if let (Term::Const(a), Term::Const(b)) = (lo_t, hi_t)
                            && a <= b
                        {
                            ls.insert(Term::Const(b - a));
                        }
                        for sub in &self.subs {
                            if (sub.left == hi_t || st.val.canon(sub.left) == hi_t)
                                && (sub.right == lo_t || st.val.canon(sub.right) == lo_t)
                            {
                                ls.insert(Term::Val(sub.result));
                            }
                        }
                        if !ls.is_empty() {
                            st.mem
                                .carrier_words
                                .insert((c_pl.clone(), CarrierWord::Len), ls.clone());
                            st.mem.carrier_words.insert((c_pl, CarrierWord::Cap), ls);
                        }
                    }
                    _ => {}
                }
            }
            Inst::Call { call } => {
                let site = &self.b.calls[call.index()];
                let pure_rt = matches!(
                    site.callee,
                    Callee::Runtime(
                        RtOp::WorkSteps
                            | RtOp::ByteCapacity { .. }
                            | RtOp::ReleaseStaticBytes
                            | RtOp::StaticString
                            | RtOp::DestId
                            | RtOp::ZeroBytes
                    )
                );
                if site.callee == Callee::Runtime(RtOp::ZeroBytes) {
                    let args = site.args.get(&self.b.pools.args).unwrap_or_default();
                    if let Some(&Arg::Value(base)) = args.get(1)
                        && let Some(addr) = self.ptr_source[base.index()]
                    {
                        self.kill_ranged_write(st, addr);
                    }
                } else if !pure_rt {
                    self.kill_call(st, site);
                }
                match site.callee {
                    Callee::Runtime(RtOp::StaticString) => {
                        let args = site.args.get(&self.b.pools.args).unwrap_or_default();
                        let results = site.results.get(&self.b.pools.values).unwrap_or_default();
                        if let (Some(&Arg::Value(req_len)), Some(&ptr)) =
                            (args.get(1), results.first())
                        {
                            st.val.non_null.insert(ptr.0);
                            st.val.alloc_bound.insert(ptr.0, self.term_of(req_len));
                        }
                    }
                    Callee::Runtime(RtOp::ByteCapacity { carrier }) => {
                        let args = site.args.get(&self.b.pools.args).unwrap_or_default();
                        let results = site.results.get(&self.b.pools.values).unwrap_or_default();
                        if let (Some(&Arg::Value(raw)), Some(&res)) =
                            (args.first(), results.first())
                        {
                            let raw_t = self.term_of(raw);
                            let res_t = Term::Val(res.0);
                            // Only a byte carrier's word can carry a literal's tag;
                            // any other carrier's capacity is the word itself.
                            if crate::byte_carrier(&self.m.types, carrier) {
                                st.val.add_le(res_t, raw_t);
                            } else {
                                st.val.add_eq(res_t, raw_t);
                            }
                            for ((_, word), terms) in &mut st.mem.carrier_words {
                                if *word == CarrierWord::Cap && terms.contains(&raw_t) {
                                    terms.insert(res_t);
                                }
                            }
                        }
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }
}
