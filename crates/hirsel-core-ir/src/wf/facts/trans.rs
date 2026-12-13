use super::lemmas::{Rel, Term, ValueFacts};
use std::collections::BTreeSet;

#[derive(Default)]
pub(super) struct TransScratch {
    terms: Vec<Term>,
    le_bits: Vec<u64>,
    lt_bits: Vec<u64>,
    add_le: Vec<(Term, Term)>,
    add_lt: Vec<(Term, Term)>,
}

impl ValueFacts {
    pub(super) fn proves_lt_by_chain(&self, a: Term, b: Term) -> bool {
        let mut seen = BTreeSet::new();
        let mut todo = vec![(a, false)];
        while let Some((x, lt)) = todo.pop() {
            if !seen.insert((x, lt)) {
                continue;
            }
            if (lt && self.proves_le(x, b)) || (!lt && self.proves_lt(x, b)) {
                return true;
            }
            for y in [x, self.canon(x)] {
                let at_most = self.le.pairs.run(&y, |p| &p.0).iter();
                let below = self.lt.pairs.run(&y, |p| &p.0).iter();
                todo.extend(at_most.map(|&(_, z)| (z, lt)));
                todo.extend(below.map(|&(_, z)| (z, true)));
            }
        }
        false
    }
}

/// A previous round has already joined every pair of its input edges. If
/// neither relation shrank, only paths through a new edge can add a fact.
pub(super) fn close_transitivity(facts: &mut ValueFacts, s: &mut TransScratch) -> bool {
    if let Some((le, lt)) = facts.closed.trans
        && let (Some(new_le), Some(new_lt)) =
            (facts.le.inserted_since(le), facts.lt.inserted_since(lt))
    {
        s.add_le.clear();
        s.add_lt.clear();
        for (a, b) in new_le {
            join_edge(&facts.le, a, b, &mut s.add_le);
            join_edge(&facts.lt, a, b, &mut s.add_lt);
        }
        for (a, b) in new_lt {
            join_edge(&facts.le, a, b, &mut s.add_lt);
        }
        s.add_le.extend_from_slice(&s.add_lt);
        let prepare = |pairs: &mut Vec<(Term, Term)>, relation: &Rel| {
            pairs.sort_unstable();
            pairs.dedup();
            pairs.retain(|&(a, b)| {
                a != b
                    && !matches!((a, b), (Term::Const(_), Term::Const(_)))
                    && !relation.contains(&(a, b))
            });
        };
        prepare(&mut s.add_le, &facts.le);
        prepare(&mut s.add_lt, &facts.lt);
    } else {
        return close_transitivity_bitmatrix(facts, s);
    }
    merge_consequences(facts, s)
}

fn join_edge(rel: &Rel, a: Term, b: Term, out: &mut Vec<(Term, Term)>) {
    let incoming = rel.left_slice(a);
    let outgoing = rel.right_slice(b);
    #[cfg(test)]
    super::tests::TRANS_EDGES.update(|n| n + 1 + incoming.len() + outgoing.len());
    out.extend(incoming.iter().map(|&(_, x)| (x, b)));
    out.extend(outgoing.iter().map(|&(_, y)| (a, y)));
}

fn close_transitivity_bitmatrix(facts: &mut ValueFacts, s: &mut TransScratch) -> bool {
    #[cfg(test)]
    super::tests::TRANS_EDGES.update(|n| n + facts.le.len());
    let le_slice = facts.le.as_slice();
    let fl_slice = facts.le.flipped_slice();
    let lt_slice = facts.lt.as_slice();

    s.terms.clear();
    let (mut i, mut j) = (0usize, 0usize);
    while i < le_slice.len() || j < fl_slice.len() {
        let next = match (le_slice.get(i), fl_slice.get(j)) {
            (Some(&(a, _)), Some(&(b, _))) => {
                if a < b {
                    i += 1;
                    while i < le_slice.len() && le_slice[i].0 == a {
                        i += 1;
                    }
                    a
                } else if b < a {
                    j += 1;
                    while j < fl_slice.len() && fl_slice[j].0 == b {
                        j += 1;
                    }
                    b
                } else {
                    i += 1;
                    while i < le_slice.len() && le_slice[i].0 == a {
                        i += 1;
                    }
                    j += 1;
                    while j < fl_slice.len() && fl_slice[j].0 == b {
                        j += 1;
                    }
                    a
                }
            }
            (Some(&(a, _)), None) => {
                i += 1;
                while i < le_slice.len() && le_slice[i].0 == a {
                    i += 1;
                }
                a
            }
            (None, Some(&(b, _))) => {
                j += 1;
                while j < fl_slice.len() && fl_slice[j].0 == b {
                    j += 1;
                }
                b
            }
            (None, None) => break,
        };
        s.terms.push(next);
    }
    let n = s.terms.len();
    if n < 2 {
        return false;
    }

    let first_const = s.terms.partition_point(|t| !matches!(t, Term::Const(_)));
    let words = n.div_ceil(64);
    let total_words = n * words;
    s.le_bits.clear();
    s.le_bits.resize(total_words, 0);
    s.lt_bits.clear();
    s.lt_bits.resize(total_words, 0);

    let mut cache = [u16::MAX; 256];
    for (idx, &t) in s.terms.iter().enumerate() {
        cache[t.term_bit()] = idx as u16;
    }

    let mut ai = 0usize;
    for &(a, b) in le_slice {
        while s.terms[ai] < a {
            ai += 1;
        }
        let guess = cache[b.term_bit()] as usize;
        let bi = if guess < n && s.terms[guess] == b {
            guess
        } else {
            s.terms.binary_search(&b).expect("le term indexed")
        };
        s.le_bits[ai * words + (bi >> 6)] |= 1u64 << (bi & 63);
    }

    ai = 0;
    for &(a, b) in lt_slice {
        while ai < n && s.terms[ai] < a {
            ai += 1;
        }
        if ai == n || s.terms[ai] != a {
            continue;
        }
        let guess = cache[b.term_bit()] as usize;
        let bi_opt = if guess < n && s.terms[guess] == b {
            Some(guess)
        } else {
            s.terms.binary_search(&b).ok()
        };
        if let Some(bi) = bi_opt {
            s.lt_bits[ai * words + (bi >> 6)] |= 1u64 << (bi & 63);
        }
    }

    s.add_le.clear();
    s.add_lt.clear();

    match words {
        1 => join_trans_words(s, n, 1, first_const),
        2 => join_trans_words(s, n, 2, first_const),
        _ => join_trans_words(s, n, words, first_const),
    }

    merge_consequences(facts, s)
}

fn merge_consequences(facts: &mut ValueFacts, s: &TransScratch) -> bool {
    let mut changed = false;
    if !s.add_lt.is_empty() {
        facts.lt.merge_disjoint_sorted(&s.add_lt);
        changed = true;
    }
    if !s.add_le.is_empty() {
        facts.le.merge_disjoint_sorted(&s.add_le);
        changed = true;
    }
    changed
}

#[inline(always)]
fn join_trans_words(s: &mut TransScratch, n: usize, words: usize, first_const: usize) {
    // General width (up to 8 words since `le.len() <= 256` => `n <= 512`);
    // specializing `words == 1` and `words == 2` at the call site lets LLVM
    // unroll both inner loops into straight-line register operations.
    let mut out_le = [0u64; 9];
    let mut out_lt = [0u64; 9];
    for a in 0..n {
        let base = a * words;
        let mut any = 0u64;
        for w in 0..words {
            any |= s.le_bits[base + w] | s.lt_bits[base + w];
        }
        if any == 0 {
            continue;
        }
        for w in 0..words {
            out_le[w] = 0;
            out_lt[w] = 0;
        }
        for w in 0..words {
            let mut bits = s.le_bits[base + w];
            while bits != 0 {
                let b = (w << 6) + bits.trailing_zeros() as usize;
                bits &= bits - 1;
                let bb = b * words;
                for k in 0..words {
                    out_le[k] |= s.le_bits[bb + k];
                    out_lt[k] |= s.lt_bits[bb + k];
                }
            }
            let mut bits = s.lt_bits[base + w];
            while bits != 0 {
                let b = (w << 6) + bits.trailing_zeros() as usize;
                bits &= bits - 1;
                let bb = b * words;
                for k in 0..words {
                    out_lt[k] |= s.le_bits[bb + k];
                }
            }
        }
        let ta = s.terms[a];
        for w in 0..words {
            let mut allow = u64::MAX;
            if (a >> 6) == w {
                allow &= !(1u64 << (a & 63));
            }
            if a >= first_const {
                let start = w << 6;
                if start >= first_const {
                    allow = 0;
                } else if first_const - start < 64 {
                    allow &= (1u64 << (first_const - start)) - 1;
                }
            }
            let lt_w = out_lt[w] & allow;
            let le_w = (out_le[w] & allow) | lt_w;
            let mut new_lt = lt_w & !s.lt_bits[base + w];
            while new_lt != 0 {
                let c = (w << 6) + new_lt.trailing_zeros() as usize;
                new_lt &= new_lt - 1;
                s.add_lt.push((ta, s.terms[c]));
            }
            let mut new_le = le_w & !s.le_bits[base + w];
            while new_le != 0 {
                let c = (w << 6) + new_le.trailing_zeros() as usize;
                new_le &= new_le - 1;
                s.add_le.push((ta, s.terms[c]));
            }
        }
    }
}
