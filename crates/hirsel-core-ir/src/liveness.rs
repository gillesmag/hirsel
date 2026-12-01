//! Liveness of a body's names, defined once. The returnable rewrite, the
//! capture rewrite ([`crate::capture`]) and a unit image's writer and loader
//! all read it from here, so a value one of them keeps is a value the others
//! expect.

use crate::extent::{operands, terminator_uses};
use crate::{Body, EdgeId, Terminator, ValueId};
use std::collections::{BTreeMap, BTreeSet};

/// A set of names, one bit each.
pub type Set = Vec<u64>;
pub fn has(s: &Set, k: usize) -> bool {
    s[k / 64] >> (k % 64) & 1 == 1
}
pub fn put(s: &mut Set, k: usize) {
    s[k / 64] |= 1 << (k % 64);
}
pub fn cut(s: &mut Set, k: usize) {
    s[k / 64] &= !(1 << (k % 64));
}
pub fn join(s: &mut Set, t: &Set) {
    for (x, y) in s.iter_mut().zip(t) {
        *x |= *y;
    }
}

pub fn successors(b: &Body, bi: usize) -> Vec<usize> {
    let edge = |e: EdgeId| b.edges[e.index()].target.index();
    match &b.terminators[bi] {
        Terminator::Jump(e) => vec![edge(*e)],
        Terminator::Branch { yes, no, .. } => vec![edge(*yes), edge(*no)],
        Terminator::Switch {
            arms, otherwise, ..
        } => arms
            .get(&b.pools.arms)
            .unwrap_or_default()
            .iter()
            .map(|a| edge(a.edge))
            .chain([edge(*otherwise)])
            .collect(),
        Terminator::Raise { cleanup, .. } => cleanup.iter().map(|c| c.index()).collect(),
        Terminator::Return(_) | Terminator::Propagate | Terminator::Unreachable => vec![],
    }
}

pub fn params(b: &Body, bi: usize) -> &[ValueId] {
    b.blocks[bi].params.get(&b.pools.values).unwrap_or_default()
}

/// Names (values, then addresses: value `v` is `v`, address `a` is
/// `values + a`) live just after each instruction in `wanted`: read on some
/// path from there before being defined again, on the instruction's own
/// failure edge included. An instruction's results are among them when
/// something later reads them.
pub fn live_after(b: &Body, wanted: &BTreeSet<usize>) -> BTreeMap<usize, Set> {
    let names = b.values.len() + b.addresses.len();
    let words = names.div_ceil(64).max(1);
    let n = b.blocks.len();
    let mut live_in: Vec<Set> = vec![vec![0; words]; n];
    let mut out = BTreeMap::new();
    let mut pass = |live_in: &mut Vec<Set>, record: bool| -> bool {
        let mut changed = false;
        for bi in (0..n).rev() {
            let mut now = vec![0; words];
            for t in successors(b, bi) {
                let mut s = live_in[t].clone();
                for p in params(b, t) {
                    cut(&mut s, p.index());
                }
                join(&mut now, &s);
            }
            for u in terminator_uses(b, bi) {
                put(&mut now, u);
            }
            let range = b.blocks[bi].insts;
            let first = range.start as usize;
            let insts = range.get(&b.insts).unwrap_or_default();
            for (k, inst) in insts.iter().enumerate().rev() {
                if record && wanted.contains(&(first + k)) {
                    // A site's failure continues with what its fail block needs.
                    let mut after = now.clone();
                    if let Some(f) = inst.fail(b) {
                        join(&mut after, &live_in[f.index()]);
                    }
                    out.insert(first + k, after);
                }
                let (uses, defs) = operands(b, inst);
                for d in defs {
                    cut(&mut now, d);
                }
                for u in uses {
                    put(&mut now, u);
                }
                if let Some(f) = inst.fail(b) {
                    let s = live_in[f.index()].clone();
                    join(&mut now, &s);
                }
            }
            if now != live_in[bi] {
                live_in[bi] = now;
                changed = true;
            }
        }
        changed
    };
    while pass(&mut live_in, false) {}
    pass(&mut live_in, true);
    out
}
