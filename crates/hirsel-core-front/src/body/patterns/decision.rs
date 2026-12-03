//! Emit pattern tests before any bindings or moves.
use super::*;

impl Cx<'_, '_, '_> {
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
                let Some(no) = no.filter(|_| self.live()) else {
                    return;
                };
                let yes = self.new_block(&[]);
                for i in 0..pat.fields.len {
                    let alt = self.patterns.fields[(pat.fields.start + i) as usize];
                    let last = i + 1 == pat.fields.len;
                    let next = if last { no } else { self.new_block(&[]) };
                    self.pattern_tests(alt, subject, Some(next));
                    self.jump(yes, &[], pat.site);
                    if !last {
                        self.start(next);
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
                }
                for i in 0..pat.fields.len {
                    let child = self.patterns.fields[(pat.fields.start + i) as usize];
                    if matches!(self.pat_head(child), Head::Any | Head::Bind(..)) {
                        continue;
                    }
                    let ty = self.pat(child).ty;
                    let field = self.pattern_at(subject, case, i, ty, pat.site);
                    self.pattern_tests(child, field, no);
                }
            }
            _ => {}
        }
    }
}
