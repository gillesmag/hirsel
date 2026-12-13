//! Mathematical u64 inequalities for windows and counted updates. The two
//! clients supply their own premises. No CFG, definition or memory lookup here.
use crate::{CompareOp, ValueId};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Word {
    Value(ValueId),
    Const(u64),
}

use Word::*;
const MAX: i128 = u64::MAX as i128;
const EDGES: usize = 96;
const TERMS: usize = 16;

type Triple = (Word, Word, Word);

#[derive(Clone, Default)]
pub(crate) struct Relations {
    // (x, y, d) means x - y <= d, with constants relative to zero.
    edges: Vec<(Word, Word, i128)>,
    // (p, width, end) means p + width <= end, without carry.
    spans: Vec<Triple>,
    differences: Vec<Triple>,
    // Only completed, exact products.
    products: Vec<Triple>,
}

fn base(x: Word) -> (Word, i128) {
    match x {
        Const(n) => (Const(0), i128::from(n)),
        _ => (x, 0),
    }
}

impl Relations {
    pub(crate) fn forget(&mut self, v: ValueId) {
        let v = Value(v);
        self.edges.retain(|&(x, y, _)| x != v && y != v);
        for rows in [&mut self.spans, &mut self.products, &mut self.differences] {
            rows.retain(|&(x, y, z)| x != v && y != v && z != v);
        }
    }

    pub(crate) fn intersect(&mut self, other: &Self) -> bool {
        let size =
            |s: &Self| s.edges.len() + s.spans.len() + s.products.len() + s.differences.len();
        let before = size(self);
        self.edges.retain(|e| other.edges.contains(e));
        self.spans.retain(|e| other.spans.contains(e));
        self.differences.retain(|e| other.differences.contains(e));
        self.products.retain(|e| other.products.contains(e));
        before != size(self)
    }

    pub(crate) fn edge(&mut self, x: Word, y: Word, d: i128) {
        let (x, a) = base(x);
        let (y, b) = base(y);
        let Some(c) = d.checked_sub(a).and_then(|d| d.checked_add(b)) else {
            return;
        };
        if x == y || (x == Const(0) && c >= 0) {
            return;
        }
        match self
            .edges
            .binary_search_by_key(&(x, y), |&(u, v, _)| (u, v))
        {
            Ok(i) => self.edges[i].2 = self.edges[i].2.min(c),
            Err(i) if self.edges.len() < EDGES => self.edges.insert(i, (x, y, c)),
            _ => {}
        }
    }

    // Relax a bounded number of edges. Every partial path is an upper
    // bound. In particular i < stop gives i <= MAX-1 even without a
    // constant stop. A stride d needs a path all the way to MAX-d.
    fn difference(&self, x: Word, y: Word) -> Option<i128> {
        let (x, a) = base(x);
        let (y, b) = base(y);
        let offset = a.checked_sub(b)?;
        if x == y {
            return Some(offset);
        }
        let mut best = MAX;
        let mut paths = std::collections::BTreeMap::from([(x, 0i128)]);
        let mut work = vec![x];
        let mut probes = 512usize;
        while let Some(from) = work.pop() {
            let cost = paths[&from];
            let upper = if from == y || from == Const(0) {
                0
            } else {
                MAX
            };
            best = best.min(cost.checked_add(upper)?);
            let first = self.edges.partition_point(|&(u, _, _)| u < from);
            for &(u, to, d) in &self.edges[first..] {
                if u != from || probes == 0 {
                    break;
                }
                probes -= 1;
                let next = cost.checked_add(d)?;
                if paths.get(&to).is_none_or(|&old| next < old) {
                    paths.insert(to, next);
                    work.push(to);
                }
            }
        }
        best.checked_add(offset)
    }

    pub(crate) fn within(&self, x: Word, width: u64, limit: Word) -> bool {
        self.difference(x, limit)
            .is_some_and(|d| d <= -i128::from(width))
    }

    pub(crate) fn implies(&self, x: Word, op: CompareOp, y: Word) -> bool {
        let le = |x, y| self.difference(x, y).is_some_and(|d| d <= 0);
        let lt = |x, y| self.difference(x, y).is_some_and(|d| d < 0);
        match op {
            CompareOp::Lt => lt(x, y),
            CompareOp::Le => le(x, y),
            CompareOp::Gt => lt(y, x),
            CompareOp::Ge => le(y, x),
            CompareOp::Eq => le(x, y) && le(y, x),
            CompareOp::Ne => lt(x, y) || lt(y, x),
        }
    }

    pub(crate) fn span(&mut self, a: Word, b: Word, end: Word) {
        if self.spans.len() < TERMS && !self.spans.contains(&(a, b, end)) {
            self.spans.push((a, b, end));
        }
        for (x, k) in [(a, b), (b, a)] {
            let width = if let Const(k) = k { i128::from(k) } else { 0 };
            self.edge(x, end, -width);
        }
    }

    // A shifted start can consume exactly the room freed by a shorter width.
    fn covers(&self, a: Word, b: Word, p: Word, w: Word) -> bool {
        [(a, b), (b, a)].into_iter().any(|(x, y)| {
            self.difference(x, p)
                .and_then(|dx| dx.checked_add(self.difference(y, w)?))
                .is_some_and(|d| d <= 0)
        })
    }

    pub(crate) fn add_fits(&self, a: Word, b: Word) -> bool {
        if let (x, Const(k)) = if matches!(a, Const(_)) {
            (b, a)
        } else {
            (a, b)
        } && self.within(x, k, Const(u64::MAX))
        {
            return true;
        }
        self.spans.iter().any(|&(p, w, _)| self.covers(a, b, p, w))
    }

    pub(crate) fn subtract(&mut self, hi: Word, lo: Word, diff: Word) {
        if let Some(&(_, _, old)) = self
            .differences
            .iter()
            .find(|&&(x, y, _)| x == hi && y == lo)
        {
            self.edge(diff, old, 0);
            self.edge(old, diff, 0);
        }
        if self.differences.len() < TERMS {
            self.differences.push((hi, lo, diff));
        }
        self.sum(lo, diff, hi);
    }

    pub(crate) fn sum(&mut self, a: Word, b: Word, end: Word) {
        for (x, k) in [(a, b), (b, a)] {
            if let Const(k) = k {
                self.edge(end, x, i128::from(k));
            }
        }
        if !matches!((a, b), (Const(_), _) | (_, Const(_))) {
            for i in 0..self.spans.len() {
                let (p, w, n) = self.spans[i];
                if self.covers(a, b, p, w) {
                    self.edge(end, n, 0);
                }
            }
        }
        self.span(a, b, end);
    }

    pub(crate) fn mul_fits(&self, x: Word, y: Word) -> bool {
        self.products.iter().any(|&(b, s, _)| {
            factors(x, y, b, s).any(|(a, b, _)| self.implies(a, CompareOp::Le, b))
        })
    }

    pub(crate) fn product(&mut self, x: Word, y: Word, result: Word) {
        if self.products.len() >= TERMS || self.products.contains(&(x, y, result)) {
            return;
        }
        for i in 0..self.products.len() {
            let (u, v, other) = self.products[i];
            for (a, b, s) in factors(x, y, u, v) {
                for (a, b, small, large) in [(a, b, result, other), (b, a, other, result)] {
                    if let Some(d) = self.difference(a, b)
                        && d <= 0
                    {
                        self.edge(small, large, 0);
                        // The product order itself need not be strict: s can be zero.
                        if d < 0 {
                            self.span(small, s, large);
                        }
                    }
                }
            }
        }
        self.products.push((x, y, result));
    }
}

fn factors(x: Word, y: Word, u: Word, v: Word) -> impl Iterator<Item = Triple> {
    [(x, y), (y, x)].into_iter().flat_map(move |(a, s)| {
        [(u, v), (v, u)]
            .into_iter()
            .filter_map(move |(b, t)| (s == t).then_some((a, b, s)))
    })
}
