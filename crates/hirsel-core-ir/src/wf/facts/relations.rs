//! Reconstruct mathematical premises independently from converged verifier
//! facts and the original body. Only normal continuations dominate a use.
use super::*;
use crate::residue::loops::relations::{Relations, Word};

fn word(t: Term) -> Word {
    match t {
        Term::Val(v) => Word::Value(ValueId(v)),
        Term::Const(k) => Word::Const(k),
    }
}

fn orders(b: &Body, facts: &ValueFacts) -> Relations {
    let mut r = Relations::default();
    let unsigned = |x| match x {
        Term::Val(v) => b.values[v as usize] == Ty::Scalar(Scalar::U64),
        Term::Const(_) => true,
    };
    let t = |x| word(facts.canon(x));
    // Reserve room for exact offsets and identity edges before copying
    // redundant transitive inequalities from storage closure.
    for &(z, x, y) in facts.no_wrap_add.iter().take(16) {
        r.span(t(x), t(y), t(Term::Val(z)));
    }
    for &(x, y) in facts.eq.iter().take(16) {
        if unsigned(x) && unsigned(y) {
            r.edge(t(x), t(y), 0);
            r.edge(t(y), t(x), 0);
        }
    }
    for &(x, y, n) in facts.range_in.iter().take(16) {
        r.span(t(x), t(y), t(n));
    }
    for (rel, d) in [(&facts.lt, -1), (&facts.le, 0)] {
        for &(x, y) in rel.pairs.iter().take(32) {
            if unsigned(x) && unsigned(y) {
                r.edge(t(x), t(y), d);
            }
        }
    }
    r
}

pub(super) struct Available<'a> {
    flow: dominance::Flow<'a>,
    arithmetic: Vec<(usize, usize)>,
}

impl<'a> Available<'a> {
    pub(super) fn new(b: &'a Body, debit: &Debit<'_>) -> Result<Self, Error> {
        let mut arithmetic = Vec::new();
        for (bi, block) in b.blocks.iter().enumerate() {
            for (k, inst) in block.insts.get(&b.insts).unwrap().iter().enumerate() {
                let result = match *inst {
                    Inst::Binary {
                        op: BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul,
                        result,
                        ..
                    }
                    | Inst::IntArith {
                        op: ArithOp::Add | ArithOp::Sub | ArithOp::Mul,
                        result,
                        mode: ArithMode::Checked,
                        ..
                    } => result,
                    _ => continue,
                };
                if b.values[result.index()] == Ty::Scalar(Scalar::U64) && arithmetic.len() < 48 {
                    debit.reserve(&mut arithmetic, 1)?;
                    arithmetic.push((bi, k));
                }
            }
        }
        Ok(Self {
            flow: dominance::Flow::new(b),
            arithmetic,
        })
    }

    pub(super) fn proves(
        &self,
        b: &Body,
        facts: &ValueFacts,
        at: (usize, usize),
        edit: Removal,
        debit: &Debit<'_>,
    ) -> Result<bool, Error> {
        let inst = |(bi, k): (usize, usize)| &b.insts[b.blocks[bi].insts.start as usize + k];
        let (left, right) = match *inst(at) {
            Inst::Binary { left, right, .. }
            | Inst::IntArith { left, right, .. }
            | Inst::Compare { left, right, .. } => (left, right),
            _ => return Ok(false),
        };
        if b.values[left.index()] != Ty::Scalar(Scalar::U64) {
            return Ok(false);
        }
        debit.charge_members(self.arithmetic.len() + 1)?;
        let mut r = orders(b, facts);
        let term = |v: ValueId| word(facts.canon(Term::Val(v.0)));
        for &def in &self.arithmetic {
            if !self.flow.available(def, at) {
                continue;
            }
            match *inst(def) {
                Inst::Binary {
                    op,
                    left,
                    right,
                    result,
                    ..
                } => {
                    let (x, y, z) = (term(left), term(right), term(result));
                    match op {
                        BinaryOp::Add => r.sum(x, y, z),
                        BinaryOp::Sub => r.subtract(x, y, z),
                        BinaryOp::Mul => r.product(x, y, z),
                        _ => {}
                    }
                }
                Inst::IntArith {
                    mode: ArithMode::Checked,
                    op,
                    left,
                    right,
                    result,
                    flag: Some(flag),
                } => {
                    let (x, y, z) = (term(left), term(right), term(result));
                    let clear = facts.const_u64(flag) == Some(0);
                    match op {
                        ArithOp::Add if clear || r.add_fits(x, y) => r.sum(x, y, z),
                        ArithOp::Sub if clear => r.subtract(x, y, z),
                        ArithOp::Mul if clear || r.mul_fits(x, y) => r.product(x, y, z),
                        _ => {}
                    }
                }
                _ => {}
            }
        }
        let (x, y) = (term(left), term(right));
        Ok(match (edit, inst(at)) {
            (
                Removal::Arithmetic,
                Inst::Binary {
                    op: BinaryOp::Add, ..
                }
                | Inst::IntArith {
                    op: ArithOp::Add,
                    mode: ArithMode::Checked,
                    flag: Some(_),
                    ..
                },
            ) => r.add_fits(x, y),
            (
                Removal::Arithmetic,
                Inst::Binary {
                    op: BinaryOp::Mul, ..
                }
                | Inst::IntArith {
                    op: ArithOp::Mul,
                    mode: ArithMode::Checked,
                    flag: Some(_),
                    ..
                },
            ) => r.mul_fits(x, y),
            (
                Removal::Arithmetic,
                Inst::Binary {
                    op: BinaryOp::Sub, ..
                }
                | Inst::IntArith {
                    op: ArithOp::Sub,
                    mode: ArithMode::Checked,
                    flag: Some(_),
                    ..
                },
            ) => r.implies(y, CompareOp::Le, x),
            (Removal::Compare(truth), &Inst::Compare { op, .. }) => {
                r.implies(x, if truth { op } else { negate_cmp(op) }, y)
            }
            _ => false,
        })
    }
}

impl Analysis<'_> {
    // A rewritten byte access still needs a proof from the current carrier.
    // Even a wrapping unsigned offset x+k is at most the mathematical x+k.
    // Only completed sums supply the reverse (no-carry) direction.
    pub(in crate::wf::facts) fn byte_within(
        &self,
        facts: &ValueFacts,
        off: Term,
        width: u64,
        limit: Term,
    ) -> bool {
        if facts.proves_range_in(off, Term::Const(width), limit) {
            return true;
        }
        let mut r = orders(self.b, facts);
        let term = |x| word(facts.canon(x));
        for add in self.adds.iter().take(48) {
            if Term::Val(add.result) == off {
                for (x, k) in [(add.left, add.right), (add.right, add.left)] {
                    if let Term::Const(k) = facts.canon(k) {
                        r.edge(term(off), term(x), i128::from(k));
                    }
                }
            }
        }
        r.within(term(off), width, term(limit))
    }
}
