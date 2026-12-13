use super::*;
use hirsel_core_ir::SwitchArm;
use hirsel_core_layout::Body as ShapeBody;

pub(super) const SWITCH_ARMS: usize = 4;

impl Cx<'_, '_, '_> {
    pub(super) fn match_switch(
        &mut self,
        scrutinee: NodeId,
        ids: &[u32],
        subject: Subject,
        n: NodeId,
    ) -> Option<Vec<BlockId>> {
        let value = subject.value?;
        if ids.len() < SWITCH_ARMS
            || !self.live()
            || self.compact_adt(subject.ty).is_some()
            || self.constant_branch(scrutinee).is_some()
        {
            return None;
        }
        let (last, tested) = ids.split_last().unwrap();
        let rest = matches!(self.pat_head(*last), Head::Any | Head::Bind(..));
        let tested = if rest { tested } else { ids };
        let mut keys = Vec::with_capacity(tested.len());
        let mut tag = None;
        for &id in tested {
            if self.erasable(id) {
                return None;
            }
            let pat = self.pat(id);
            match pat.head {
                Head::Product(Some(case))
                    if pat
                        .fields
                        .get(&self.patterns.fields)
                        .unwrap()
                        .iter()
                        .all(|&f| matches!(self.pat_head(f), Head::Any | Head::Bind(..))) =>
                {
                    tag.get_or_insert(self.rep(subject.ty).ok()?.pointee()?);
                    keys.push((i128::from(case), u64::from(case)));
                }
                Head::Range(lo, hi) if lo == hi && tag.is_none() => {
                    let ty = self.ir_ty(pat.ty)?;
                    let (_, w) = ty.int()?;
                    if self.b.values[value.index()] != ty {
                        return None;
                    }
                    keys.push((lo, (lo as u64) & (u64::MAX >> (64 - w))));
                }
                _ => return None,
            }
        }
        if tag.is_some() && keys.len() != tested.len() {
            return None;
        }
        let mut sorted: Vec<_> = keys.iter().map(|k| k.0).collect();
        sorted.sort_unstable();
        sorted.dedup();
        let span = sorted.last()? - sorted.first()? + 1;
        if sorted.len() != keys.len() || span > 2 * ids.len() as i128 {
            return None;
        }
        if !rest {
            let ty = self.pattern_type(subject.ty);
            let row = self.e.type_row(self.p, &mut self.t, ty)?;
            let ShapeBody::Variant(cases) = &self.e.module.types[row.index()].body else {
                return None;
            };
            if cases.len() != keys.len() || cases.len() > 64 {
                return None;
            }
            keys.pop();
        }
        let value = match tag {
            Some(ty) => {
                let address = self.fields_of(AddressBase::Value(value), ty, n);
                let result = self.value(Ty::Scalar(Scalar::U32));
                self.inst(Inst::Case { result, address }, n);
                result
            }
            None => value,
        };
        let entries: Vec<_> = ids.iter().map(|_| self.new_block(&[])).collect();
        let mut cases = Vec::with_capacity(keys.len());
        for (&(_, bits), &block) in keys.iter().zip(&entries) {
            cases.push(SwitchArm {
                value: bits,
                edge: self.edge(block, &[]),
            });
        }
        let arms = PoolRange::push(&mut self.b.pools.arms, cases);
        let otherwise = self.edge(*entries.last().unwrap(), &[]);
        self.decide(
            Terminator::Switch {
                value,
                arms,
                otherwise,
            },
            n,
        );
        Some(entries)
    }
    pub(super) fn assert_case(&mut self, subject: Subject, case: u32, n: NodeId) {
        if !self.live() || self.compact_adt(subject.ty).is_some() {
            return;
        }
        if let (Some(value), Ok(Some(ty))) = (subject.value, self.rep(subject.ty).map(Rep::pointee))
        {
            let a = self.fields_of(AddressBase::Value(value), ty, n);
            let tag = self.value(Ty::Scalar(Scalar::U32));
            self.inst(
                Inst::Case {
                    result: tag,
                    address: a,
                },
                n,
            );
            let right = self
                .konst(Ty::Scalar(Scalar::U32), u64::from(case), n)
                .unwrap();
            let condition = self.value(Ty::Scalar(Scalar::Bool));
            self.inst(
                Inst::Compare {
                    result: condition,
                    op: CompareOp::Eq,
                    left: tag,
                    right,
                },
                n,
            );
            let yes = self.new_block(&[]);
            let dead = self.new_block(&[]);
            let ye = self.edge(yes, &[]);
            let ne = self.edge(dead, &[]);
            self.end(
                Terminator::Branch {
                    condition,
                    yes: ye,
                    no: ne,
                },
                Some(n),
            );
            self.start(dead);
            self.end(Terminator::Unreachable, Some(n));
            self.start(yes);
        }
    }
    pub(super) fn pattern_compare(
        &mut self,
        value: Option<ValueId>,
        ty: Ty,
        bits: u64,
        op: CompareOp,
        no: Option<BlockId>,
        n: NodeId,
    ) {
        if let (Some(left), Some(no)) = (value, no)
            && self.live()
        {
            let right = self.konst(ty, bits, n).unwrap();
            let result = self.value(Ty::Scalar(Scalar::Bool));
            self.inst(
                Inst::Compare {
                    result,
                    op,
                    left,
                    right,
                },
                n,
            );
            self.pattern_branch(result, no, n);
        }
    }
    pub(super) fn pattern_branch(&mut self, condition: ValueId, no: BlockId, n: NodeId) {
        let yes = self.new_block(&[]);
        let ye = self.edge(yes, &[]);
        let ne = self.edge(no, &[]);
        self.decide(
            Terminator::Branch {
                condition,
                yes: ye,
                no: ne,
            },
            n,
        );
        self.start(yes);
    }
    pub(in crate::body) fn pattern_tests(
        &mut self,
        id: u32,
        subject: Subject,
        no: Option<BlockId>,
    ) {
        if id == 0 {
            return;
        }
        let pat = self.pat(id);
        match pat.head {
            Head::Or => {
                let named = self.patterns.named.contains_key(&id);
                if !self.live() || no.is_none() && !named {
                    return;
                }
                let choice = named.then(|| {
                    let slot = self.entry_slot(PlaceTy::Value(Ty::Scalar(Scalar::U32)), pat.site);
                    self.patterns.choices.insert(id, slot);
                    slot
                });
                let yes = self.new_block(&[]);
                for i in 0..pat.fields.len {
                    let alt = self.patterns.fields[(pat.fields.start + i) as usize];
                    let last = i + 1 == pat.fields.len;
                    let next = if last { no } else { Some(self.new_block(&[])) };
                    self.pattern_tests(alt, subject, next);
                    if let Some(address) = choice
                        && let Some(value) =
                            self.konst(Ty::Scalar(Scalar::U32), u64::from(i), pat.site)
                    {
                        self.inst(Inst::Store { address, value }, pat.site);
                    }
                    self.jump(yes, &[], pat.site);
                    if !last {
                        self.start(next.unwrap());
                    }
                }
                self.start(yes);
            }
            Head::Range(lo, hi) => {
                let Some(ty) = self.ir_ty(pat.ty) else {
                    return;
                };
                let bits = |v: i128| match ty.int() {
                    Some((_, w)) => (v as u64) & (u64::MAX >> (64 - w)),
                    _ => v as u64,
                };
                if lo == hi {
                    self.pattern_compare(subject.value, ty, bits(lo), CompareOp::Eq, no, pat.site);
                } else {
                    self.pattern_compare(subject.value, ty, bits(lo), CompareOp::Ge, no, pat.site);
                    self.pattern_compare(subject.value, ty, bits(hi), CompareOp::Le, no, pat.site);
                }
            }
            Head::String | Head::Bytes => {
                let (Some(value), Some(no)) = (subject.value, no) else {
                    return;
                };
                if !self.live() {
                    return;
                }
                let owners = self.owner_mark();
                let want = if pat.head == Head::String {
                    self.t.mk(TyKind::View(pat.ty))
                } else {
                    pat.ty
                };
                let (_, literal) = self.literal(pat.site, expect(want), false);
                let result = match self.compare_places(
                    pat.ty,
                    CompareOp::Eq,
                    Some(value),
                    literal,
                    pat.site,
                ) {
                    Ok(value) => value,
                    Err(what) => {
                        self.gap(pat.site, what);
                        None
                    }
                };
                self.end_owners(owners, None, false, pat.site);
                if let Some(result) = result {
                    self.pattern_branch(result, no, pat.site);
                }
            }
            Head::Product(case) => {
                if let Some(case) = case
                    && self.compact_adt(subject.ty).is_some()
                    && let Some(value) = subject.value
                    && self.live()
                {
                    let tag = self.compact_tag(value, subject.ty, pat.site);
                    self.pattern_compare(
                        tag,
                        Ty::Scalar(Scalar::U32),
                        u64::from(case),
                        CompareOp::Eq,
                        no,
                        pat.site,
                    );
                } else if let Some(case) = case
                    && let (Some(value), Ok(Some(ty))) =
                        (subject.value, self.rep(subject.ty).map(Rep::pointee))
                    && self.live()
                {
                    if no.is_some() {
                        let a = self.fields_of(AddressBase::Value(value), ty, pat.site);
                        let tag = self.value(Ty::Scalar(Scalar::U32));
                        self.inst(
                            Inst::Case {
                                result: tag,
                                address: a,
                            },
                            pat.site,
                        );
                        self.pattern_compare(
                            Some(tag),
                            Ty::Scalar(Scalar::U32),
                            u64::from(case),
                            CompareOp::Eq,
                            no,
                            pat.site,
                        );
                    } else {
                        self.assert_case(subject, case, pat.site);
                    }
                }
                let mut tested_any = false;
                for i in 0..pat.fields.len {
                    let child = self.patterns.fields[(pat.fields.start + i) as usize];
                    if matches!(self.pat_head(child), Head::Any | Head::Bind(..)) {
                        continue;
                    }
                    if tested_any && let Some(case) = case {
                        self.assert_case(subject, case, pat.site);
                    }
                    let ty = self.pat(child).ty;
                    let field = self.pattern_at(subject, case, i, ty, pat.site);
                    self.pattern_tests(child, field, no);
                    tested_any = true;
                }
            }
            _ => {}
        }
    }
    pub(super) fn bind_chosen_arm<R>(
        &mut self,
        id: u32,
        subject: Subject,
        pattern: NodeId,
        guard: Option<NodeId>,
        no: Option<BlockId>,
        arm: impl FnOnce(&mut Self) -> R,
    ) -> R {
        if let Some(predicate) = guard {
            let owners = self.owner_mark();
            let holds = self.freezes.len();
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
            let outer = std::mem::replace(&mut self.patterns.guard, true);
            let (_, result) = self.expr(predicate, expect(BOOL));
            self.patterns.guard = outer;
            self.end_owners(owners, None, true, predicate);
            if let (Some(value), Some(no)) = (result, no)
                && self.live()
            {
                self.pattern_branch(value, no, predicate);
            }
            self.unfreeze(holds, |_| None);
        }
        self.selection_released(|cx| {
            let chosen = cx.chosen_pattern(id, subject, pattern);
            let outer = std::mem::replace(&mut cx.patterns.rebind, guard.is_some());
            cx.bind_pattern(id, chosen, false);
            cx.patterns.rebind = outer;
            arm(cx)
        })
    }
}
