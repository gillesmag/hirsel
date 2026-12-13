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
    // p + width <= end without carry, or p + width < end if strict.
    spans: Vec<(Word, Word, Word, bool)>,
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
        self.spans
            .retain(|&(x, y, z, _)| x != v && y != v && z != v);
        for rows in [&mut self.products, &mut self.differences] {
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
        self.record_span(a, b, end, false);
    }

    fn record_span(&mut self, a: Word, b: Word, end: Word, strict: bool) {
        if let Some(old) = self
            .spans
            .iter_mut()
            .find(|s| (s.0, s.1, s.2) == (a, b, end))
        {
            old.3 |= strict;
        } else if self.spans.len() < TERMS {
            self.spans.push((a, b, end, strict));
        }
        for (x, k) in [(a, b), (b, a)] {
            let width = if let Const(k) = k { i128::from(k) } else { 0 };
            self.edge(x, end, -width - i128::from(strict));
        }
    }

    // A shifted start can consume exactly the room freed by a shorter width.
    fn sum_difference(&self, a: Word, b: Word, p: Word, w: Word) -> Option<i128> {
        [(a, b), (b, a)]
            .into_iter()
            .filter_map(|(x, y)| self.difference(x, p)?.checked_add(self.difference(y, w)?))
            .min()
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
        self.spans
            .iter()
            .any(|&(p, w, _, _)| self.sum_difference(a, b, p, w).is_some_and(|d| d <= 0))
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
        // A constant offset in a fixed window already has an exact
        // difference edge. Avoid redundant paths for such windows.
        if matches!((a, b), (Const(_), _) | (_, Const(_)))
            && self.products.is_empty()
            && self
                .spans
                .iter()
                .all(|&(x, y, ..)| matches!((x, y), (Const(_), _) | (_, Const(_))))
        {
            return self.span(a, b, end);
        }
        // Preserve the full slack: x+k < width must leave at least k+1
        // units after row+x, even if the addition of k is a separate op.
        let count = self.spans.len();
        for i in 0..count {
            let (p, width, limit, strict) = self.spans[i];
            if limit != end
                && let Some(d) = self.sum_difference(a, b, p, width)
                && d <= 0
            {
                self.edge(end, limit, d.saturating_sub(i128::from(strict)));
            }
        }
        // Translate an inner span through its enclosing base. From
        // row + width <= total and base + total <= limit, derive
        // (base + row) + width <= limit. Also handles scaled columns.
        for (base, row) in [(a, b), (b, a)] {
            for i in 0..count {
                let (x, y, total, inner_strict) = self.spans[i];
                let width = if x == row {
                    y
                } else if y == row {
                    x
                } else {
                    continue;
                };
                for j in 0..count {
                    let (p, w, limit, outer_strict) = self.spans[j];
                    let capacity = if base == p {
                        w
                    } else if base == w {
                        p
                    } else {
                        continue;
                    };
                    if limit != end
                        && let Some(d) = self.difference(total, capacity)
                        && d <= 0
                    {
                        self.record_span(end, width, limit, inner_strict || outer_strict || d < 0);
                    }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn translated_variable_offset_needs_strict_room() {
        let [row, width, end, x, k, col, start, index] =
            std::array::from_fn(|i| Value(ValueId(i as u32)));
        for strict in [false, true] {
            let mut r = Relations::default();
            r.span(row, width, end);
            r.sum(x, k, col);
            r.edge(col, width, -i128::from(strict));
            r.sum(row, x, start);
            assert!(r.add_fits(start, k));
            r.sum(start, k, index);
            assert_eq!(r.within(index, 1, end), strict);
        }
    }

    #[test]
    fn translated_scaled_columns_keep_only_the_proven_slack() {
        let [
            base,
            h,
            stride,
            y,
            cols,
            x,
            total,
            end,
            row,
            start,
            width,
            col,
            cell,
        ] = std::array::from_fn(|i| Value(ValueId(i as u32)));
        let mut r = Relations::default();
        r.edge(y, h, -1);
        r.edge(x, cols, -1);
        r.edge(width, stride, 0);
        r.product(h, stride, total);
        r.sum(total, base, end);
        r.product(stride, y, row);
        r.sum(base, row, start);
        r.product(cols, Const(4), width);
        r.product(Const(4), x, col);
        assert!(r.add_fits(start, col));
        r.sum(start, col, cell);
        assert!(r.within(cell, 4, end));
        assert!(!r.within(cell, 5, end));
        assert!(r.add_fits(cell, Const(4)));
        assert!(!r.add_fits(cell, Const(5)));
    }
}
