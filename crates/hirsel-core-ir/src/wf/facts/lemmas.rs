pub(super) use super::closure::close_lemmas;
pub(super) use super::sorted::{ConstMap, Rel, Row, Set, Term};
use super::*;

#[inline(always)]
fn any_spelling(a: Term, ca: Term, mut f: impl FnMut(Term) -> bool) -> bool {
    f(a) || (ca != a && f(ca))
}

#[inline(always)]
fn any_probe(a: Term, b: Term, ca: Term, cb: Term, mut f: impl FnMut(Term, Term) -> bool) -> bool {
    if f(a, b) {
        return true;
    }
    let a_diff = ca != a;
    let b_diff = cb != b;
    if !(a_diff || b_diff) {
        return false;
    }
    if f(ca, cb) {
        return true;
    }
    if a_diff && b_diff {
        return f(a, cb) || f(ca, b);
    }
    false
}

#[derive(Clone, Copy, Debug)]
pub(super) enum BoolExpr {
    Cmp {
        op: CompareOp,
        left: ValueId,
        right: ValueId,
    },
    Not(ValueId),
    And(ValueId, ValueId),
    Or(ValueId, ValueId),
    CheckedOverflow {
        op: ArithOp,
        left: ValueId,
        right: ValueId,
        result: ValueId,
    },
}

#[derive(Clone, Copy, Debug)]
pub(super) struct AddDef {
    pub(super) result: u32,
    pub(super) left: Term,
    pub(super) right: Term,
    pub(super) always_no_wrap: bool,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct SubDef {
    pub(super) result: u32,
    pub(super) left: Term,
    pub(super) right: Term,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct ValueFacts {
    pub(super) contradiction: bool,
    pub(super) consts: ConstMap,
    pub(super) lt: Rel,
    pub(super) le: Rel,
    pub(super) eq: Set<(Term, Term)>,
    pub(super) ne: Set<(Term, Term)>,
    ne_term_bits: [u64; 4],
    pub(super) non_null: BTreeSet<u32>,
    pub(super) alloc_bound: BTreeMap<u32, Term>,
    pub(super) no_wrap_add: Set<(u32, Term, Term)>,
    pub(super) range_in: Set<(Term, Term, Term)>,
    pub(super) closed: ClosedSteps,
}

#[derive(Clone, Debug, Default)]
pub(super) struct ClosedSteps {
    pub(super) all: Option<[u64; 11]>,
    pub(super) eq: Option<[u64; 2]>,
    pub(super) le: Option<[u64; 4]>,
    pub(super) lt: Option<[u64; 2]>,
    pub(super) trans: Option<((u32, u32), (u32, u32))>,
    pub(super) adds: Option<[u64; 6]>,
    pub(super) subs: Option<[u64; 6]>,
    pub(super) ranges: Option<[u64; 5]>,
    pub(super) always_no_wrap_seeded: Option<(u64, u64)>,
    pub(super) range_le: Option<Set<(Term, Term, Term)>>,
    pub(super) ne_gen: u32,
    pub(super) ne_count: u32,
    pub(super) ne_recent: [(u8, u8); 16],
    pub(super) le_delta: Option<(u64, (u32, u32), (u32, u32), (u32, u32))>,
    pub(super) adds_delta: Option<([u64; 4], (u32, u32), (u32, u32))>,
    pub(super) subs_delta: Option<([u64; 3], (u32, u32), (u32, u32), (u32, u32))>,
    pub(super) ranges_delta: Option<([u64; 2], (u32, u32), (u32, u32), (u32, u32))>,
    pub(super) val_mask: [u64; 4],
}

impl ClosedSteps {
    #[inline(always)]
    pub(super) fn ne_cursor(&self) -> (u32, u32) {
        (self.ne_gen, self.ne_count)
    }

    #[inline(always)]
    pub(super) fn record_ne(&mut self, a: Term, b: Term) {
        self.ne_recent[(self.ne_count as usize) & 15] = (a.term_bit() as u8, b.term_bit() as u8);
        self.ne_count = self.ne_count.wrapping_add(1);
    }

    #[inline]
    pub(super) fn ne_dirty_since(&self, epoch: u32, count: u32) -> Option<[u64; 4]> {
        if self.ne_gen != epoch {
            return None;
        }
        let delta = self.ne_count.wrapping_sub(count);
        if delta > 16 {
            return None;
        }
        let mut bits = [0u64; 4];
        for i in 0..delta {
            let (ab, bb) = self.ne_recent[(count.wrapping_add(i) as usize) & 15];
            bits[(ab as usize) >> 6] |= 1u64 << (ab & 63);
            bits[(bb as usize) >> 6] |= 1u64 << (bb & 63);
        }
        Some(bits)
    }
}

impl PartialEq for ClosedSteps {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

impl Eq for ClosedSteps {}

impl ValueFacts {
    pub(super) fn fact_stamps(&self) -> [u64; 7] {
        [
            self.consts.stamp(),
            self.lt.pairs.stamp(),
            self.le.pairs.stamp(),
            self.eq.stamp(),
            self.ne.stamp(),
            self.no_wrap_add.stamp(),
            self.range_in.stamp(),
        ]
    }

    #[inline(always)]
    pub(super) fn canon(&self, t: Term) -> Term {
        match t {
            Term::Val(v) => self.consts.get(&v).map_or(t, |&k| Term::Const(k)),
            Term::Const(_) => t,
        }
    }

    #[inline(always)]
    pub(super) fn const_u64(&self, v: ValueId) -> Option<u64> {
        self.consts.get(&v.0).copied()
    }

    pub(super) fn add_const(&mut self, v: u32, k: u64) {
        if let Some(old) = self.consts.insert(v, k)
            && old != k
        {
            self.contradiction = true;
        }
        if let Some(ref mut key) = self.closed.all {
            let idx = (v as usize) & 255;
            if (self.closed.val_mask[idx >> 6] & (1u64 << (idx & 63))) == 0 {
                key[0] = self.consts.stamp();
            }
        }
    }

    pub(super) fn add_le(&mut self, a: Term, b: Term) {
        if let (Term::Const(x), Term::Const(y)) = (self.canon(a), self.canon(b))
            && x > y
        {
            self.contradiction = true;
        }
        if a != b && !(matches!(a, Term::Const(_)) && matches!(b, Term::Const(_))) {
            self.le.insert((a, b));
        }
    }

    pub(super) fn add_lt(&mut self, a: Term, b: Term) {
        if a == b {
            self.contradiction = true;
            return;
        }
        let (ca, cb) = (self.canon(a), self.canon(b));
        if let (Term::Const(x), Term::Const(y)) = (ca, cb)
            && x >= y
        {
            self.contradiction = true;
        }
        if !(matches!(a, Term::Const(_)) && matches!(b, Term::Const(_))) {
            self.lt.insert((a, b));
            self.le.insert((a, b));
            self.add_ne(a, b);
            if !matches!(b, Term::Const(_)) {
                self.lt.insert((Term::Const(0), b));
                self.le.insert((Term::Const(1), b));
            }
            if let Term::Const(x) = ca
                && x < u64::MAX
                && !matches!(b, Term::Const(_))
            {
                self.le.insert((Term::Const(x + 1), b));
            }
            if let Term::Const(y) = cb
                && y > 0
                && !matches!(a, Term::Const(_))
            {
                self.le.insert((a, Term::Const(y - 1)));
            }
        }
    }

    pub(super) fn add_ne(&mut self, a: Term, b: Term) {
        if a == b || self.canon(a) == self.canon(b) {
            self.contradiction = true;
        }
        if a != b && !(matches!(a, Term::Const(_)) && matches!(b, Term::Const(_))) {
            let pair = if a < b { (a, b) } else { (b, a) };
            if self.ne.insert(pair) {
                let b0 = pair.0.term_bit();
                let b1 = pair.1.term_bit();
                self.ne_term_bits[b0 >> 6] |= 1u64 << (b0 & 63);
                self.ne_term_bits[b1 >> 6] |= 1u64 << (b1 & 63);
                self.closed.record_ne(pair.0, pair.1);
                if let Some(ref mut key) = self.closed.all {
                    let unreferenced = |t: Term| match t {
                        Term::Val(v) => {
                            let idx = (v as usize) & 255;
                            (self.closed.val_mask[idx >> 6] & (1u64 << (idx & 63))) == 0
                        }
                        Term::Const(_) => false,
                    };
                    if unreferenced(a) || unreferenced(b) {
                        key[4] = self.ne.stamp();
                    }
                }
            }
        }
    }

    pub(super) fn add_eq(&mut self, a: Term, b: Term) {
        if a == b {
            return;
        }
        if let (Term::Const(x), Term::Const(y)) = (self.canon(a), self.canon(b))
            && x != y
        {
            self.contradiction = true;
        }
        match (a, b) {
            (Term::Val(v), Term::Const(k)) | (Term::Const(k), Term::Val(v)) => {
                self.add_const(v, k);
            }
            (Term::Const(_), Term::Const(_)) => {}
            _ => {
                let pair = if a < b { (a, b) } else { (b, a) };
                self.eq.insert(pair);
                self.le.insert((a, b));
                self.le.insert((b, a));
            }
        }
    }

    pub(super) fn is_contradictory(&self) -> bool {
        if self.contradiction {
            return true;
        }
        if self.consts.is_empty() {
            for &(a, b) in &self.ne {
                if a == b {
                    return true;
                }
            }
            for &(a, b) in &self.lt {
                if a == b {
                    return true;
                }
                if let (Term::Const(x), Term::Const(y)) = (a, b)
                    && x >= y
                {
                    return true;
                }
            }
            for &(a, b) in &self.le {
                if let (Term::Const(x), Term::Const(y)) = (a, b)
                    && x > y
                {
                    return true;
                }
            }
            for &(a, b) in &self.eq {
                if let (Term::Const(x), Term::Const(y)) = (a, b)
                    && x != y
                {
                    return true;
                }
            }
            return false;
        }
        for &(a, b) in &self.ne {
            if self.canon(a) == self.canon(b) {
                return true;
            }
        }
        for &(a, b) in &self.lt {
            let (ca, cb) = (self.canon(a), self.canon(b));
            if ca == cb {
                return true;
            }
            if let (Term::Const(x), Term::Const(y)) = (ca, cb)
                && x >= y
            {
                return true;
            }
        }
        for &(a, b) in &self.le {
            if let (Term::Const(x), Term::Const(y)) = (self.canon(a), self.canon(b))
                && x > y
            {
                return true;
            }
        }
        for &(a, b) in &self.eq {
            if let (Term::Const(x), Term::Const(y)) = (self.canon(a), self.canon(b))
                && x != y
            {
                return true;
            }
        }
        false
    }

    #[inline]
    pub(super) fn has_ne(&self, a: Term, b: Term) -> bool {
        self.has_ne_canon(a, b, self.canon(a), self.canon(b))
    }

    #[inline(always)]
    fn ne_has_term(&self, t: Term) -> bool {
        let idx = t.term_bit();
        (self.ne_term_bits[idx >> 6] & (1u64 << (idx & 63))) != 0
    }

    fn rebuild_ne_term_bits(&mut self) {
        let mut bits = [0u64; 4];
        for &(a, b) in self.ne.as_slice() {
            let b0 = a.term_bit();
            let b1 = b.term_bit();
            bits[b0 >> 6] |= 1u64 << (b0 & 63);
            bits[b1 >> 6] |= 1u64 << (b1 & 63);
        }
        self.ne_term_bits = bits;
    }

    #[inline]
    pub(super) fn has_ne_canon(&self, a: Term, b: Term, ca: Term, cb: Term) -> bool {
        if let (Term::Const(x), Term::Const(y)) = (ca, cb) {
            return x != y;
        }
        if self.ne.is_empty() {
            return false;
        }
        if (!self.ne_has_term(a) && (ca == a || !self.ne_has_term(ca)))
            || (!self.ne_has_term(b) && (cb == b || !self.ne_has_term(cb)))
        {
            return false;
        }
        any_probe(a, b, ca, cb, |x, y| {
            let pair = if x < y { (x, y) } else { (y, x) };
            self.ne.contains(&pair)
        })
    }

    #[inline]
    pub(super) fn proves_le(&self, a: Term, b: Term) -> bool {
        self.proves_le_canon(a, b, self.canon(a), self.canon(b))
    }

    pub(super) fn proves_le_canon(&self, a: Term, b: Term, ca: Term, cb: Term) -> bool {
        if ca == cb || a == b {
            return true;
        }
        if ca == Term::Const(0) {
            return true;
        }
        if let (Term::Const(x), Term::Const(y)) = (ca, cb) {
            return x <= y;
        }
        if any_probe(a, b, ca, cb, |x, y| x == y || self.le.contains(&(x, y))) {
            return true;
        }
        if let Term::Const(c) = cb {
            let le_no_cval = !self.consts.overlaps(self.le.right_val_bits());
            let lt_no_cval = !self.consts.overlaps(self.lt.right_val_bits());
            if any_spelling(a, ca, |x| {
                self.right_has_upper_le(x, c, le_no_cval)
                    || self.right_has_upper_lt(x, c, lt_no_cval)
            }) {
                return true;
            }
        }
        if let Term::Const(c) = ca {
            let le_no_cval = !self.consts.overlaps(self.le.left_val_bits());
            let lt_no_cval = !self.consts.overlaps(self.lt.left_val_bits());
            if any_spelling(b, cb, |y| {
                self.left_has_lower_le(y, c, le_no_cval) || self.left_has_lower_lt(y, c, lt_no_cval)
            }) {
                return true;
            }
        }
        false
    }

    #[inline]
    fn right_has_upper_le(&self, x: Term, c: u64, no_cval: bool) -> bool {
        if no_cval && !self.le.has_const_upper(x) {
            return false;
        }
        let slice = self.le.right_slice(x);
        if slice.is_empty() {
            return false;
        }
        if no_cval {
            if !matches!(slice[slice.len() - 1].1, Term::Const(_)) {
                return false;
            }
            let first_c = slice.partition_point(|&(_, y)| !matches!(y, Term::Const(_)));
            return matches!(slice[first_c].1, Term::Const(k) if k <= c);
        }
        for &(_, y) in slice {
            match y {
                Term::Const(k) => return k <= c,
                Term::Val(_) => {
                    if let Term::Const(k) = self.canon(y)
                        && k <= c
                    {
                        return true;
                    }
                }
            }
        }
        false
    }

    #[inline]
    fn right_has_upper_lt(&self, x: Term, c: u64, no_cval: bool) -> bool {
        if no_cval && !self.lt.has_const_upper(x) {
            return false;
        }
        let slice = self.lt.right_slice(x);
        if slice.is_empty() {
            return false;
        }
        if no_cval {
            if !matches!(slice[slice.len() - 1].1, Term::Const(_)) {
                return false;
            }
            let first_c = slice.partition_point(|&(_, y)| !matches!(y, Term::Const(_)));
            for &(_, y) in &slice[first_c..] {
                if let Term::Const(k) = y {
                    if k > 0 {
                        return k - 1 <= c;
                    }
                }
            }
            return false;
        }
        for &(_, y) in slice {
            match y {
                Term::Const(k) => {
                    if k > 0 {
                        return k - 1 <= c;
                    }
                }
                Term::Val(_) => {
                    if let Term::Const(k) = self.canon(y)
                        && k > 0
                        && k - 1 <= c
                    {
                        return true;
                    }
                }
            }
        }
        false
    }

    #[inline]
    fn left_has_lower_le(&self, y: Term, c: u64, no_cval: bool) -> bool {
        if no_cval && !self.le.has_const_lower(y) {
            return false;
        }
        let slice = self.le.left_slice(y);
        if slice.is_empty() {
            return false;
        }
        if let Term::Const(k) = slice[slice.len() - 1].1
            && c <= k
        {
            return true;
        }
        if no_cval {
            return false;
        }
        for &(_, x) in slice {
            if matches!(x, Term::Const(_)) {
                break;
            }
            if let Term::Const(k) = self.canon(x)
                && c <= k
            {
                return true;
            }
        }
        false
    }

    #[inline]
    fn left_has_lower_lt(&self, y: Term, c: u64, no_cval: bool) -> bool {
        if no_cval && !self.lt.has_const_lower(y) {
            return false;
        }
        let slice = self.lt.left_slice(y);
        if slice.is_empty() {
            return false;
        }
        for &(_, x) in slice.iter().rev() {
            match x {
                Term::Const(k) => {
                    if k < u64::MAX {
                        if c <= k + 1 {
                            return true;
                        }
                        break;
                    }
                }
                Term::Val(_) => break,
            }
        }
        if no_cval {
            return false;
        }
        for &(_, x) in slice {
            if matches!(x, Term::Const(_)) {
                break;
            }
            if let Term::Const(k) = self.canon(x)
                && k < u64::MAX
                && c <= k + 1
            {
                return true;
            }
        }
        false
    }

    #[inline]
    pub(super) fn proves_lt(&self, a: Term, b: Term) -> bool {
        self.proves_lt_canon(a, b, self.canon(a), self.canon(b))
    }

    pub(super) fn proves_lt_canon(&self, a: Term, b: Term, ca: Term, cb: Term) -> bool {
        if let (Term::Const(x), Term::Const(y)) = (ca, cb) {
            return x < y;
        }
        if any_probe(a, b, ca, cb, |x, y| self.lt.contains(&(x, y))) {
            return true;
        }
        if self.has_ne_canon(a, b, ca, cb) && self.proves_le_canon(a, b, ca, cb) {
            return true;
        }
        if let Term::Const(c) = cb
            && c > 0
            && self.proves_le_canon(a, Term::Const(c - 1), ca, Term::Const(c - 1))
        {
            return true;
        }
        if let Term::Const(c) = ca
            && c < u64::MAX
            && self.proves_le_canon(Term::Const(c + 1), b, Term::Const(c + 1), cb)
        {
            return true;
        }
        false
    }

    pub(super) fn proves_range_in(&self, start: Term, len: Term, bound: Term) -> bool {
        let (cs, cl, cb) = (self.canon(start), self.canon(len), self.canon(bound));
        if cl == Term::Const(0) && self.proves_le_canon(start, bound, cs, cb) {
            return true;
        }
        if cl == Term::Const(1) && self.proves_lt_canon(start, bound, cs, cb) {
            return true;
        }
        if cs == Term::Const(0) && self.proves_le_canon(len, bound, cl, cb) {
            return true;
        }
        if let (Term::Const(s), Term::Const(l), Term::Const(b)) = (cs, cl, cb) {
            return s.checked_add(l).is_some_and(|e| e <= b);
        }
        if let (Term::Const(s), Term::Const(b)) = (cs, cb)
            && s <= b
            && self.proves_le_canon(len, Term::Const(b - s), cl, Term::Const(b - s))
        {
            return true;
        }
        for &(s, l, b) in &self.range_in {
            if (s == start || self.canon(s) == cs)
                && self.proves_le(len, l)
                && self.proves_le(b, bound)
            {
                return true;
            }
        }
        if let (Term::Const(s), Term::Const(l)) = (cs, cl)
            && let Some(end) = s.checked_add(l)
            && self.proves_le_canon(Term::Const(end), bound, Term::Const(end), cb)
        {
            return true;
        }
        false
    }

    pub(super) fn intersect(&mut self, other: &Self) -> bool {
        let previous_stamps = self.fact_stamps();
        let range_bounds = |v: &Self| {
            v.closed
                .range_le
                .as_ref()
                .is_some_and(|r| r.stamp() == v.range_in.stamp())
        };
        let both_have_bounds = range_bounds(self) && range_bounds(other);
        let mut changed = false;
        if self.contradiction && !other.contradiction {
            self.contradiction = false;
            changed = true;
        }
        let mut extra_le: Vec<(Term, Term)> = Vec::new();
        let mut extra_lt: Vec<(Term, Term)> = Vec::new();
        if self.consts.stamp() != other.consts.stamp() {
            for (&v, &k1) in &self.consts {
                if let Some(&k2) = other.consts.get(&v) {
                    if k1 != k2 {
                        extra_le.push((Term::Val(v), Term::Const(k1.max(k2))));
                        let lo = k1.min(k2);
                        if lo > 0 {
                            extra_le.push((Term::Const(lo), Term::Val(v)));
                        }
                    }
                } else {
                    let tv = Term::Val(v);
                    keep_bounds(&other.le, tv, &mut extra_le, |a, b| {
                        self.proves_le(a.unwrap_or(Term::Const(k1)), b.unwrap_or(Term::Const(k1)))
                    });
                    keep_bounds(&other.lt, tv, &mut extra_lt, |a, b| {
                        self.proves_lt(a.unwrap_or(Term::Const(k1)), b.unwrap_or(Term::Const(k1)))
                    });
                }
            }
            for (&v, &k2) in &other.consts {
                if !self.consts.contains_key(&v) {
                    let tv = Term::Val(v);
                    keep_bounds(&self.le, tv, &mut extra_le, |a, b| {
                        other.proves_le(a.unwrap_or(Term::Const(k2)), b.unwrap_or(Term::Const(k2)))
                    });
                    keep_bounds(&self.lt, tv, &mut extra_lt, |a, b| {
                        other.proves_lt(a.unwrap_or(Term::Const(k2)), b.unwrap_or(Term::Const(k2)))
                    });
                }
            }
            changed |= self.consts.intersect_eq(&other.consts);
        }
        if extra_le.is_empty() && extra_lt.is_empty() {
            changed |= self.lt.intersect(&other.lt);
            changed |= self.le.intersect(&other.le);
        } else if changed {
            self.lt.intersect(&other.lt);
            self.le.intersect(&other.le);
            for pair in extra_le {
                self.le.insert(pair);
            }
            for pair in extra_lt {
                self.lt.insert(pair);
                self.le.insert(pair);
            }
        } else {
            let before_lt = (!extra_lt.is_empty()).then(|| self.lt.clone());
            let before_le = self.le.clone();
            let lt_cut = self.lt.intersect(&other.lt);
            self.le.intersect(&other.le);
            for pair in extra_le {
                self.le.insert(pair);
            }
            for pair in extra_lt {
                self.lt.insert(pair);
                self.le.insert(pair);
            }
            changed |= match before_lt {
                Some(ref b) => self.lt != *b,
                None => lt_cut,
            } || self.le != before_le;
        }
        changed |= self.eq.intersect(&other.eq);
        if self.ne.intersect(&other.ne) {
            self.rebuild_ne_term_bits();
            changed = true;
        }
        let before = self.non_null.len();
        self.non_null.retain(|x| other.non_null.contains(x));
        changed |= self.non_null.len() != before;
        let before = self.alloc_bound.len();
        self.alloc_bound
            .retain(|k, v| other.alloc_bound.get(k) == Some(v));
        changed |= self.alloc_bound.len() != before;
        changed |= self.no_wrap_add.intersect(&other.no_wrap_add);
        changed |= self.range_in.intersect(&other.range_in);
        if changed && previous_stamps != self.fact_stamps() {
            let seeds = self
                .closed
                .always_no_wrap_seeded
                .filter(|seed| Some(*seed) == other.closed.always_no_wrap_seeded);
            self.closed = ClosedSteps {
                always_no_wrap_seeded: seeds,
                range_le: both_have_bounds.then(|| self.range_in.clone()),
                ..ClosedSteps::default()
            };
        }
        changed
    }

    pub(super) fn forget_val(&mut self, v: u32) {
        let t = Term::Val(v);
        let previous_stamps = self.fact_stamps();
        self.consts.remove(&v);
        self.lt.retain(|&(a, b)| a != t && b != t);
        self.le.retain(|&(a, b)| a != t && b != t);
        self.eq.retain(|&(a, b)| a != t && b != t);
        let ne_before = self.ne.len();
        self.ne.retain(|&(a, b)| a != t && b != t);
        if self.ne.len() != ne_before {
            self.rebuild_ne_term_bits();
        }
        self.non_null.remove(&v);
        self.alloc_bound.remove(&v);
        self.alloc_bound.retain(|_, b| *b != t);
        self.no_wrap_add
            .retain(|&(r, a, b)| r != v && a != t && b != t);
        self.range_in
            .retain(|&(s, l, b)| s != t && l != t && b != t);
        if self.fact_stamps() != previous_stamps {
            self.closed = ClosedSteps::default();
        }
    }

    pub(super) fn project_params(&mut self, pairs: &[(u32, u32)]) {
        if pairs.is_empty() {
            return;
        }
        let map_term = |t: Term, old_p: &BTreeSet<u32>| -> Option<Term> {
            match t {
                Term::Const(_) => Some(t),
                Term::Val(v) => {
                    if let Some(&(_, p)) = pairs.iter().find(|&&(a, _)| a == v) {
                        Some(Term::Val(p))
                    } else if old_p.contains(&v) {
                        None
                    } else {
                        Some(t)
                    }
                }
            }
        };
        let old_p: BTreeSet<u32> = pairs
            .iter()
            .filter(|&&(a, p)| a != p)
            .map(|&(_, p)| p)
            .collect();
        let snap = self.clone();
        for &p in &old_p {
            self.forget_val(p);
        }
        for &(a, p) in pairs {
            if a == p {
                continue;
            }
            if let Some(&k) = snap.consts.get(&a) {
                self.consts.insert(p, k);
            }
            if snap.non_null.contains(&a) {
                self.non_null.insert(p);
            }
            if let Some(&bound) = snap.alloc_bound.get(&a)
                && let Some(nb) = map_term(bound, &old_p)
            {
                self.alloc_bound.insert(p, nb);
            }
        }
        for &(x, y) in &snap.lt {
            if let (Some(nx), Some(ny)) = (map_term(x, &old_p), map_term(y, &old_p))
                && (nx != x || ny != y)
            {
                self.add_lt(nx, ny);
            }
        }
        for &(x, y) in &snap.le {
            if let (Some(nx), Some(ny)) = (map_term(x, &old_p), map_term(y, &old_p))
                && (nx != x || ny != y)
            {
                self.add_le(nx, ny);
            }
        }
        for &(x, y) in &snap.eq {
            if let (Some(nx), Some(ny)) = (map_term(x, &old_p), map_term(y, &old_p))
                && (nx != x || ny != y)
            {
                self.add_eq(nx, ny);
            }
        }
        for &(x, y) in &snap.ne {
            if let (Some(nx), Some(ny)) = (map_term(x, &old_p), map_term(y, &old_p))
                && (nx != x || ny != y)
            {
                self.add_ne(nx, ny);
            }
        }
        for &(s, l, b) in &snap.range_in {
            if let (Some(ns), Some(nl), Some(nb)) = (
                map_term(s, &old_p),
                map_term(l, &old_p),
                map_term(b, &old_p),
            ) && (ns != s || nl != l || nb != b)
            {
                self.range_in.insert((ns, nl, nb));
            }
        }
    }
    pub(super) fn referenced_val_mask(&self, adds: &[AddDef], subs: &[SubDef]) -> [u64; 4] {
        let le_b = self.le.term_val_bits();
        let lt_b = self.lt.term_val_bits();
        let mut mask = [
            le_b[0] | lt_b[0],
            le_b[1] | lt_b[1],
            le_b[2] | lt_b[2],
            le_b[3] | lt_b[3],
        ];
        let mut mark_term = |t: Term| {
            if let Term::Val(v) = t {
                let idx = (v as usize) & 255;
                mask[idx >> 6] |= 1u64 << (idx & 63);
            }
        };
        for &(a, b) in self.eq.as_slice() {
            mark_term(a);
            mark_term(b);
        }
        for &(a, b) in self.ne.as_slice() {
            mark_term(a);
            mark_term(b);
        }
        for &(a, k, n) in self.range_in.as_slice() {
            mark_term(a);
            mark_term(k);
            mark_term(n);
        }
        for add in adds {
            mark_term(Term::Val(add.result));
            mark_term(add.left);
            mark_term(add.right);
        }
        for sub in subs {
            mark_term(Term::Val(sub.result));
            mark_term(sub.left);
            mark_term(sub.right);
        }
        mask
    }
}

pub(super) fn upper_const(facts: &ValueFacts, t: Term) -> Option<u64> {
    if let Term::Const(k) = facts.canon(t) {
        return Some(k);
    }
    let no_cval = !facts.consts.overlaps(facts.le.right_val_bits());
    if no_cval && !facts.le.has_const_upper(t) {
        return None;
    }
    let slice = facts.le.right_slice(t);
    if slice.is_empty() {
        return None;
    }
    let mut best: Option<u64> = None;
    if no_cval {
        if !matches!(slice[slice.len() - 1].1, Term::Const(_)) {
            return None;
        }
        let first_c = slice.partition_point(|&(_, y)| !matches!(y, Term::Const(_)));
        return match slice[first_c].1 {
            Term::Const(k) => Some(k),
            _ => None,
        };
    }
    for &(_, b) in slice {
        match b {
            Term::Const(k) => {
                best = Some(best.map_or(k, |cur| cur.min(k)));
                break;
            }
            Term::Val(_) => {
                if let Term::Const(k) = facts.canon(b) {
                    best = Some(best.map_or(k, |cur| cur.min(k)));
                }
            }
        }
    }
    best
}

fn keep_bounds(
    rel: &Rel,
    tv: Term,
    out: &mut Vec<(Term, Term)>,
    proves: impl Fn(Option<Term>, Option<Term>) -> bool,
) {
    for &(_, b) in rel.right_slice(tv) {
        if proves(None, Some(b)) {
            out.push((tv, b));
        }
    }
    for &(_, a) in rel.left_slice(tv) {
        if a != tv && proves(Some(a), None) {
            out.push((a, tv));
        }
    }
}
