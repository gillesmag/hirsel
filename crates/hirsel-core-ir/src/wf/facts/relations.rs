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
    // Constant windows use the storage closure's shifted endpoints
    // directly, including those needed to discharge checked word reads.
    let constant_windows = facts.no_wrap_add.iter().take(16).all(|&(_, x, y)| {
        matches!(facts.canon(x), Term::Const(_)) || matches!(facts.canon(y), Term::Const(_))
    });
    // Repeated length reads form cliques of equal terms. Import a
    // spanning forest and share their order edges, leaving room for
    // arithmetic definitions even after several element stores.
    let mut names = BTreeMap::new();
    let term = |x| word(facts.canon(x));
    for &(x, y) in facts.eq.iter().take(32) {
        if unsigned(x) && unsigned(y) {
            let (x, y) = (term(x), term(y));
            let x = names.get(&x).copied().unwrap_or(x);
            let y = names.get(&y).copied().unwrap_or(y);
            if x != y && names.len() < 16 {
                let (root, other) = (x.min(y), x.max(y));
                r.edge(root, other, 0);
                r.edge(other, root, 0);
                for name in names.values_mut() {
                    if *name == other {
                        *name = root;
                    }
                }
                names.insert(other, root);
            }
        }
    }
    let t = |x| names.get(&term(x)).copied().unwrap_or_else(|| term(x));
    for &(z, x, y) in facts.no_wrap_add.iter().take(16) {
        r.span(t(x), t(y), t(Term::Val(z)));
    }
    if constant_windows {
        derived_spans(&mut r, facts);
    }
    for (rel, d) in [(&facts.lt, -1), (&facts.le, 0)] {
        let mut imported = BTreeSet::new();
        for &(x, y) in rel.pairs.iter().take(128) {
            if unsigned(x) && unsigned(y) && (d < 0 || !facts.lt.contains(&(x, y))) {
                let (a, b) = (t(x), t(y));
                if a != b && imported.insert((a, b)) {
                    r.edge(a, b, d);
                    if imported.len() == 32 {
                        break;
                    }
                }
            }
        }
    }
    r
}

// The storage closure enumerates every shorter length and larger bound.
// Import these last so they cannot crowd out exact or translated spans.
fn derived_spans(r: &mut Relations, facts: &ValueFacts) {
    let t = |x| word(facts.canon(x));
    for &(x, y, n) in facts.range_in.iter().take(16) {
        r.span(t(x), t(y), t(n));
    }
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
                        mode: ArithMode::Checked | ArithMode::Wrapping,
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

    // A rewritten wrapping operation supplies an exact equation only if
    // earlier premises independently exclude wrap. Never infer that from
    // the mode, from the planner, or from the access being checked.
    fn replay(
        &self,
        b: &Body,
        facts: &ValueFacts,
        at: (usize, usize),
        debit: &Debit<'_>,
    ) -> Result<Relations, Error> {
        let inst = |(bi, k): (usize, usize)| &b.insts[b.blocks[bi].insts.start as usize + k];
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
                    mode: mode @ (ArithMode::Checked | ArithMode::Wrapping),
                    op,
                    left,
                    right,
                    result,
                    flag,
                } => {
                    let (x, y, z) = (term(left), term(right), term(result));
                    let clear = mode == ArithMode::Checked
                        && flag.is_some_and(|v| facts.const_u64(v) == Some(0));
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
        derived_spans(&mut r, facts);
        Ok(r)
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
        let r = self.replay(b, facts, at, debit)?;
        let term = |v: ValueId| word(facts.canon(Term::Val(v.0)));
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
        derived_spans(&mut r, facts);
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

// Recheck only accesses that need a relational proof after rewriting.
// Recompute the fixed point without global AddDefs, just as for removals.
// The current carrier must independently supply the length at each use.
pub(in crate::wf::facts) fn verify_accesses(
    mut analysis: Analysis<'_>,
    mut pending: Vec<(usize, usize)>,
    debit: &Debit<'_>,
) -> Result<(), Error> {
    let b = analysis.b;
    prepare(&mut analysis);
    pending.sort_unstable();
    let defs = Available::new(b, debit)?;
    let mut remaining = pending.len();
    visit_entry_states(
        &analysis,
        b,
        debit,
        |_, _| Ok(()),
        |bi, mut st| {
            let start = pending.partition_point(|&(block, _)| block < bi);
            let mut next = pending[start..]
                .iter()
                .take_while(|&&(block, _)| block == bi)
                .peekable();
            for (k, inst) in b.blocks[bi].insts.get(&b.insts).unwrap().iter().enumerate() {
                let Some(&&(_, at)) = next.peek() else { break };
                if k == at {
                    close_lemmas(&mut st.val, &[], &[]);
                    let r = defs.replay(b, &st.val, (bi, k), debit)?;
                    let mut prove_index = |a: AddressId| {
                        let (carrier, idx) = match &analysis.addr_storage[a.index()].trailing {
                            Some(StorageAccess::Index { carrier, idx, .. })
                            | Some(StorageAccess::Byte {
                                carrier,
                                off: idx,
                                width: Some(1),
                            }) => (carrier, *idx),
                            _ => return,
                        };
                        let Some(lengths) = st
                            .mem
                            .carrier_words
                            .get(&(carrier.clone(), CarrierWord::Len))
                        else {
                            return;
                        };
                        let index = analysis.term_of(idx);
                        for &len in lengths.iter().take(16) {
                            if r.within(word(st.val.canon(index)), 1, word(st.val.canon(len))) {
                                st.val.add_lt(index, len);
                                break;
                            }
                        }
                    };
                    match *inst {
                        Inst::Read { address, .. } | Inst::Store { address, .. } => {
                            prove_index(address)
                        }
                        Inst::Call { call } => {
                            for arg in b.calls[call.index()]
                                .args
                                .get(&b.pools.args)
                                .unwrap()
                                .iter()
                                .take(32)
                            {
                                if let Arg::Address(a) = *arg {
                                    prove_index(a);
                                }
                            }
                        }
                        _ => {}
                    }
                    analysis.verify_inst(bi, &st, inst)?;
                    remaining -= 1;
                    next.next();
                }
                analysis.step_inst(&mut st, inst);
            }
            Ok(())
        },
    )?;
    if remaining != 0 {
        return Err(Error::Invalid("unverified storage access".into()));
    }
    Ok(())
}
