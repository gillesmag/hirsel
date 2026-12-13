use std::cell::Cell;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};

const BLOCK: u64 = 1 << 32;

pub(super) fn fresh() -> u64 {
    static BLOCKS: AtomicU64 = AtomicU64::new(1);
    thread_local!(static LAST: Cell<u64> = const { Cell::new(0) });
    LAST.with(|last| {
        let prev = last.get();
        let next = if prev == 0 || prev % BLOCK == BLOCK - 1 {
            BLOCKS.fetch_add(1, Ordering::Relaxed) * BLOCK
        } else {
            prev + 1
        };
        last.set(next);
        next
    })
}

pub(super) trait KeyHash {
    fn key_hash(&self) -> u64;
}

#[inline(always)]
pub(super) fn mix64(mut x: u64) -> u64 {
    x ^= x >> 30;
    x = x.wrapping_mul(0xbf58_476d_1ce4_e5b9);
    x ^= x >> 27;
    x = x.wrapping_mul(0x94d0_49bb_1331_11eb);
    x ^ (x >> 31)
}

#[inline(always)]
fn bloom_masks(h: u64) -> (u64, u64) {
    (1u64 << (h & 63), 1u64 << ((h >> 6) & 63))
}

#[derive(Clone, Debug)]
pub(super) struct Set<T> {
    items: Rc<Vec<T>>,
    bloom: [u64; 2],
    stamp: u64,
}

impl<T> Default for Set<T> {
    fn default() -> Self {
        Set {
            items: Rc::default(),
            bloom: [0; 2],
            stamp: 0,
        }
    }
}

impl<T: PartialEq> PartialEq for Set<T> {
    fn eq(&self, other: &Self) -> bool {
        self.stamp == other.stamp || self.items == other.items
    }
}

impl<T: Eq> Eq for Set<T> {}

impl<T: Ord + Copy + KeyHash> Set<T> {
    #[inline(always)]
    fn bloom_hit(&self, (m0, m1): (u64, u64)) -> bool {
        (self.bloom[0] & m0) != 0 && (self.bloom[1] & m1) != 0
    }

    #[inline(always)]
    fn bloom_set(&mut self, (m0, m1): (u64, u64)) {
        self.bloom[0] |= m0;
        self.bloom[1] |= m1;
    }

    #[inline]
    pub(super) fn insert(&mut self, x: T) -> bool {
        let m = bloom_masks(x.key_hash());
        if !self.bloom_hit(m) {
            let i = self.items.partition_point(|y| *y < x);
            Rc::make_mut(&mut self.items).insert(i, x);
            self.bloom_set(m);
            self.stamp = fresh();
            return true;
        }
        match self.items.binary_search(&x) {
            Ok(_) => false,
            Err(i) => {
                Rc::make_mut(&mut self.items).insert(i, x);
                self.bloom_set(m);
                self.stamp = fresh();
                true
            }
        }
    }

    #[inline]
    pub(super) fn insert_disjoint(&mut self, x: T) {
        let i = self.items.partition_point(|y| *y < x);
        self.insert_at(i, x);
    }

    #[inline(always)]
    pub(super) fn contains(&self, x: &T) -> bool {
        let m = bloom_masks(x.key_hash());
        if !self.bloom_hit(m) {
            return false;
        }
        self.items.binary_search(x).is_ok()
    }

    pub(super) fn len(&self) -> usize {
        self.items.len()
    }

    #[inline(always)]
    pub(super) fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub(super) fn iter(&self) -> std::slice::Iter<'_, T> {
        self.items.iter()
    }

    fn rebuild_bloom(&mut self) {
        let mut b = [0u64; 2];
        for x in self.items.iter() {
            let (m0, m1) = bloom_masks(x.key_hash());
            b[0] |= m0;
            b[1] |= m1;
        }
        self.bloom = b;
    }

    pub(super) fn retain(&mut self, mut keep: impl FnMut(&T) -> bool) {
        let Some(first) = self.items.iter().position(|x| !keep(x)) else {
            return;
        };
        let items = Rc::make_mut(&mut self.items);
        let mut write = first;
        for read in first + 1..items.len() {
            if keep(&items[read]) {
                items[write] = items[read];
                write += 1;
            }
        }
        items.truncate(write);
        self.rebuild_bloom();
        self.stamp = fresh();
    }

    pub(super) fn intersect(&mut self, other: &Self) -> bool {
        if self.stamp == other.stamp || self.items.is_empty() {
            return false;
        }
        let stamp = self.stamp;
        let mut rest = other.as_slice();
        self.retain(|x| {
            while let Some((y, tail)) = rest.split_first() {
                if y > x {
                    return false;
                }
                rest = tail;
                if x == y {
                    return true;
                }
            }
            false
        });
        self.stamp != stamp
    }

    pub(super) fn merge_disjoint_sorted(&mut self, add: &[T]) {
        if add.is_empty() {
            return;
        }
        if add.len() == 1 {
            let x = add[0];
            let i = self.items.partition_point(|y| *y < x);
            self.insert_at(i, x);
            return;
        }
        let old_len = self.items.len();
        let add_len = add.len();
        for &x in add {
            self.bloom_set(bloom_masks(x.key_hash()));
        }
        let items = Rc::make_mut(&mut self.items);
        items.reserve(add_len);
        let new_len = old_len + add_len;
        items.resize(new_len, add[0]);
        let mut i = old_len;
        let mut j = add_len;
        let mut w = new_len;
        while i > 0 && j > 0 {
            w -= 1;
            if items[i - 1] > add[j - 1] {
                i -= 1;
                items[w] = items[i];
            } else {
                j -= 1;
                items[w] = add[j];
            }
        }
        while j > 0 {
            w -= 1;
            j -= 1;
            items[w] = add[j];
        }
        self.stamp = fresh();
    }

    #[inline]
    pub(super) fn run<K: Ord>(&self, k: &K, key: impl Fn(&T) -> &K) -> &[T] {
        &self.items[self.span(k, key)]
    }

    #[inline]
    pub(super) fn span<K: Ord>(&self, k: &K, key: impl Fn(&T) -> &K) -> std::ops::Range<usize> {
        let items = self.items.as_slice();
        let start = items.partition_point(|x| key(x) < k);
        if start == items.len() || key(&items[start]) != k {
            return start..start;
        }
        let rest = &items[start..];
        let mut step = 1usize;
        while step < rest.len() && key(&rest[step]) == k {
            step <<= 1;
        }
        let lo = step >> 1;
        let hi = step.min(rest.len());
        let len = lo + rest[lo..hi].partition_point(|x| key(x) == k);
        start..start + len
    }

    #[inline(always)]
    pub(super) fn as_slice(&self) -> &[T] {
        &self.items
    }

    /// Insert `x` at `i`, which must be where it sorts and must not hold it.
    #[inline]
    pub(super) fn insert_at(&mut self, i: usize, x: T) {
        debug_assert!(i == 0 || self.items[i - 1] < x);
        debug_assert!(i == self.items.len() || x < self.items[i]);
        Rc::make_mut(&mut self.items).insert(i, x);
        self.bloom_set(bloom_masks(x.key_hash()));
        self.stamp = fresh();
    }

    #[inline(always)]
    pub(super) fn stamp(&self) -> u64 {
        self.stamp
    }
}

impl<'a, T> IntoIterator for &'a Set<T> {
    type Item = &'a T;
    type IntoIter = std::slice::Iter<'a, T>;

    fn into_iter(self) -> Self::IntoIter {
        self.items.iter()
    }
}

#[derive(Clone, Debug)]
pub(super) struct ConstMap {
    present: [u64; 4],
    keys: Vec<u32>,
    vals: Vec<u64>,
    stamp: u64,
}

impl Default for ConstMap {
    fn default() -> Self {
        ConstMap {
            present: [0; 4],
            keys: Vec::new(),
            vals: Vec::new(),
            stamp: 0,
        }
    }
}

impl PartialEq for ConstMap {
    fn eq(&self, other: &Self) -> bool {
        self.stamp == other.stamp || (self.keys == other.keys && self.vals == other.vals)
    }
}

impl Eq for ConstMap {}

impl ConstMap {
    #[inline(always)]
    fn bit_present(&self, k: u32) -> bool {
        let idx = (k as usize) & 255;
        (self.present[idx >> 6] & (1u64 << (idx & 63))) != 0
    }

    #[inline(always)]
    fn set_bit(&mut self, k: u32) {
        let idx = (k as usize) & 255;
        self.present[idx >> 6] |= 1u64 << (idx & 63);
    }

    fn rebuild_present(&mut self) {
        let mut present = [0u64; 4];
        for &k in &self.keys {
            let idx = (k as usize) & 255;
            present[idx >> 6] |= 1u64 << (idx & 63);
        }
        self.present = present;
    }

    #[inline(always)]
    pub(super) fn is_empty(&self) -> bool {
        self.keys.is_empty()
    }

    #[inline(always)]
    pub(super) fn overlaps(&self, bits: &[u64; 4]) -> bool {
        ((self.present[0] & bits[0])
            | (self.present[1] & bits[1])
            | (self.present[2] & bits[2])
            | (self.present[3] & bits[3]))
            != 0
    }

    #[inline(always)]
    pub(super) fn get(&self, k: &u32) -> Option<&u64> {
        if !self.bit_present(*k) {
            return None;
        }
        self.keys.binary_search(k).ok().map(|i| &self.vals[i])
    }

    #[inline(always)]
    pub(super) fn contains_key(&self, k: &u32) -> bool {
        self.bit_present(*k) && self.keys.binary_search(k).is_ok()
    }

    pub(super) fn insert(&mut self, k: u32, v: u64) -> Option<u64> {
        if !self.bit_present(k) {
            let i = self.keys.partition_point(|&x| x < k);
            self.keys.insert(i, k);
            self.vals.insert(i, v);
            self.set_bit(k);
            self.stamp = fresh();
            return None;
        }
        match self.keys.binary_search(&k) {
            Ok(i) => {
                if self.vals[i] != v {
                    self.stamp = fresh();
                }
                Some(std::mem::replace(&mut self.vals[i], v))
            }
            Err(i) => {
                self.keys.insert(i, k);
                self.vals.insert(i, v);
                self.set_bit(k);
                self.stamp = fresh();
                None
            }
        }
    }

    pub(super) fn remove(&mut self, k: &u32) -> Option<u64> {
        if !self.bit_present(*k) {
            return None;
        }
        let i = self.keys.binary_search(k).ok()?;
        self.keys.remove(i);
        let v = self.vals.remove(i);
        self.rebuild_present();
        self.stamp = fresh();
        Some(v)
    }

    pub(super) fn intersect_eq(&mut self, other: &Self) -> bool {
        if self.stamp == other.stamp || self.keys.is_empty() {
            return false;
        }
        if other.keys.is_empty() {
            self.keys.clear();
            self.vals.clear();
            self.present = [0; 4];
            self.stamp = fresh();
            return true;
        }
        let okeys = other.keys.as_slice();
        let ovals = other.vals.as_slice();
        let mut w = 0usize;
        let mut j = 0usize;
        for r in 0..self.keys.len() {
            let k = self.keys[r];
            let v = self.vals[r];
            while j < okeys.len() && okeys[j] < k {
                j += 1;
            }
            if j == okeys.len() {
                break;
            }
            if okeys[j] == k {
                if ovals[j] == v {
                    self.keys[w] = k;
                    self.vals[w] = v;
                    w += 1;
                }
                j += 1;
            }
        }
        if w != self.keys.len() {
            self.keys.truncate(w);
            self.vals.truncate(w);
            self.rebuild_present();
            self.stamp = fresh();
            true
        } else {
            false
        }
    }

    pub(super) fn iter(
        &self,
    ) -> std::iter::Zip<std::slice::Iter<'_, u32>, std::slice::Iter<'_, u64>> {
        self.keys.iter().zip(self.vals.iter())
    }

    #[inline(always)]
    pub(super) fn stamp(&self) -> u64 {
        self.stamp
    }
}

impl<'a> IntoIterator for &'a ConstMap {
    type Item = (&'a u32, &'a u64);
    type IntoIter = std::iter::Zip<std::slice::Iter<'a, u32>, std::slice::Iter<'a, u64>>;

    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum Term {
    Val(u32),
    Const(u64),
}

impl Term {
    #[inline(always)]
    fn key(self) -> u128 {
        match self {
            Term::Val(v) => u128::from(v),
            Term::Const(k) => 1 << 64 | u128::from(k),
        }
    }

    #[inline(always)]
    pub(super) fn term_bit(self) -> usize {
        match self {
            Term::Val(v) => (v as usize) & 255,
            Term::Const(k) => ((k as usize) ^ ((k >> 8) as usize) ^ 0xA5) & 255,
        }
    }
}

impl KeyHash for Term {
    #[inline(always)]
    fn key_hash(&self) -> u64 {
        match *self {
            Term::Val(v) => mix64(u64::from(v)),
            Term::Const(k) => mix64(k ^ 0x9e37_79b9_7f4a_7c15),
        }
    }
}

impl KeyHash for (Term, Term) {
    #[inline(always)]
    fn key_hash(&self) -> u64 {
        mix64(self.0.key_hash().rotate_left(17) ^ self.1.key_hash())
    }
}

impl KeyHash for (Term, Term, Term) {
    #[inline(always)]
    fn key_hash(&self) -> u64 {
        mix64(
            self.0.key_hash().rotate_left(23)
                ^ self.1.key_hash().rotate_left(11)
                ^ self.2.key_hash(),
        )
    }
}

impl KeyHash for (u32, Term, Term) {
    #[inline(always)]
    fn key_hash(&self) -> u64 {
        mix64(
            mix64(u64::from(self.0)).rotate_left(23)
                ^ self.1.key_hash().rotate_left(11)
                ^ self.2.key_hash(),
        )
    }
}

impl Ord for Term {
    #[inline(always)]
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.key().cmp(&other.key())
    }
}

impl PartialOrd for Term {
    #[inline(always)]
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

#[derive(Clone, Debug, Default)]
pub(super) struct Rel {
    pub(super) pairs: Set<(Term, Term)>,
    flipped: Set<(Term, Term)>,
    left_bits: [u64; 4],
    right_bits: [u64; 4],
    left_val_bits: [u64; 4],
    right_val_bits: [u64; 4],
    const_upper_bits: [u64; 4],
    const_lower_bits: [u64; 4],
    pair_bits: [u64; 16],
    reset_gen: u32,
    insert_count: u32,
    recent: [(u8, u8); 16],
    recent_ranks: [u8; 16],
}

impl PartialEq for Rel {
    fn eq(&self, other: &Self) -> bool {
        self.pairs == other.pairs
    }
}

impl Eq for Rel {}

impl Rel {
    #[inline(always)]
    fn set_term_bit(bits: &mut [u64; 4], t: Term) {
        let idx = t.term_bit();
        bits[idx >> 6] |= 1u64 << (idx & 63);
    }

    #[inline(always)]
    fn has_term_bit(bits: &[u64; 4], t: Term) -> bool {
        let idx = t.term_bit();
        (bits[idx >> 6] & (1u64 << (idx & 63))) != 0
    }

    #[inline(always)]
    fn pair_bit_indices(pair: &(Term, Term)) -> (usize, usize) {
        let h = pair.key_hash();
        ((h as usize) & 1023, ((h >> 10) as usize) & 1023)
    }

    #[inline(always)]
    fn set_pair_bits(&mut self, pair: &(Term, Term)) {
        Self::set_term_bit(&mut self.left_bits, pair.0);
        Self::set_term_bit(&mut self.right_bits, pair.1);
        match pair.0 {
            Term::Val(_) => Self::set_term_bit(&mut self.left_val_bits, pair.0),
            Term::Const(_) => Self::set_term_bit(&mut self.const_lower_bits, pair.1),
        }
        match pair.1 {
            Term::Val(_) => Self::set_term_bit(&mut self.right_val_bits, pair.1),
            Term::Const(_) => Self::set_term_bit(&mut self.const_upper_bits, pair.0),
        }
        let (b1, b2) = Self::pair_bit_indices(pair);
        self.pair_bits[b1 >> 6] |= 1u64 << (b1 & 63);
        self.pair_bits[b2 >> 6] |= 1u64 << (b2 & 63);
    }

    #[inline(always)]
    pub(super) fn may_contain_pair(&self, pair: &(Term, Term)) -> bool {
        if !Self::has_term_bit(&self.left_bits, pair.0)
            || !Self::has_term_bit(&self.right_bits, pair.1)
        {
            return false;
        }
        let (b1, b2) = Self::pair_bit_indices(pair);
        (self.pair_bits[b1 >> 6] & (1u64 << (b1 & 63))) != 0
            && (self.pair_bits[b2 >> 6] & (1u64 << (b2 & 63))) != 0
    }

    fn rebuild_bits(&mut self) {
        self.left_bits = [0; 4];
        self.right_bits = [0; 4];
        self.left_val_bits = [0; 4];
        self.right_val_bits = [0; 4];
        self.const_upper_bits = [0; 4];
        self.const_lower_bits = [0; 4];
        self.pair_bits = [0; 16];
        for i in 0..self.pairs.len() {
            let p = self.pairs.as_slice()[i];
            self.set_pair_bits(&p);
        }
    }

    #[inline(always)]
    pub(super) fn term_val_bits(&self) -> [u64; 4] {
        [
            self.left_val_bits[0] | self.right_val_bits[0],
            self.left_val_bits[1] | self.right_val_bits[1],
            self.left_val_bits[2] | self.right_val_bits[2],
            self.left_val_bits[3] | self.right_val_bits[3],
        ]
    }

    #[inline(always)]
    pub(super) fn left_val_bits(&self) -> &[u64; 4] {
        &self.left_val_bits
    }

    #[inline(always)]
    pub(super) fn right_val_bits(&self) -> &[u64; 4] {
        &self.right_val_bits
    }

    #[inline(always)]
    pub(super) fn has_const_upper(&self, a: Term) -> bool {
        Self::has_term_bit(&self.const_upper_bits, a)
    }

    #[inline(always)]
    pub(super) fn has_const_lower(&self, b: Term) -> bool {
        Self::has_term_bit(&self.const_lower_bits, b)
    }

    #[inline(always)]
    pub(super) fn flipped_slice(&self) -> &[(Term, Term)] {
        self.flipped.as_slice()
    }

    #[inline(always)]
    pub(super) fn has_left(&self, a: Term) -> bool {
        Self::has_term_bit(&self.left_bits, a)
    }

    #[inline(always)]
    pub(super) fn has_right(&self, b: Term) -> bool {
        Self::has_term_bit(&self.right_bits, b)
    }

    #[inline(always)]
    fn record_insert(&mut self, pair: &(Term, Term), rank: usize) {
        self.recent_ranks[self.insert_count as usize & 15] = rank.min(255) as u8;
        self.recent[(self.insert_count as usize) & 15] =
            (pair.0.term_bit() as u8, pair.1.term_bit() as u8);
        self.insert_count = self.insert_count.wrapping_add(1);
    }

    #[inline(always)]
    pub(super) fn delta_cursor(&self) -> (u32, u32) {
        (self.reset_gen, self.insert_count)
    }

    pub(super) fn inserted_since(
        &self,
        (epoch, count): (u32, u32),
    ) -> Option<impl Iterator<Item = (Term, Term)> + '_> {
        let added = self.insert_count.wrapping_sub(count);
        if self.reset_gen != epoch || added > 16 || self.len() > 256 {
            return None;
        }
        let rank = move |i| usize::from(self.recent_ranks[count.wrapping_add(i) as usize & 15]);
        Some((0..added).map(move |i| {
            let mut at = rank(i);
            for j in i + 1..added {
                at += usize::from(rank(j) <= at);
            }
            self.as_slice()[at]
        }))
    }

    #[inline]
    pub(super) fn dirty_since(&self, epoch: u32, count: u32) -> Option<([u64; 4], [u64; 4])> {
        if self.reset_gen != epoch {
            return None;
        }
        let delta = self.insert_count.wrapping_sub(count);
        if delta > 16 {
            return None;
        }
        let mut left = [0u64; 4];
        let mut right = [0u64; 4];
        for i in 0..delta {
            let (lb, rb) = self.recent[(count.wrapping_add(i) as usize) & 15];
            left[(lb as usize) >> 6] |= 1u64 << (lb & 63);
            right[(rb as usize) >> 6] |= 1u64 << (rb & 63);
        }
        Some((left, right))
    }

    #[inline(always)]
    pub(super) fn dirty_changed(&self, epoch: u32, count: u32) -> bool {
        self.reset_gen != epoch || self.insert_count != count
    }

    #[inline]
    pub(super) fn insert(&mut self, (a, b): (Term, Term)) -> bool {
        let idx = if !self.may_contain_pair(&(a, b)) {
            self.pairs.as_slice().partition_point(|p| *p < (a, b))
        } else {
            match self.pairs.as_slice().binary_search(&(a, b)) {
                Ok(_) => return false,
                Err(i) => i,
            }
        };
        self.pairs.insert_at(idx, (a, b));
        self.flipped.insert_disjoint((b, a));
        self.set_pair_bits(&(a, b));
        self.record_insert(&(a, b), idx);
        true
    }

    #[inline(always)]
    pub(super) fn contains(&self, pair: &(Term, Term)) -> bool {
        if !self.may_contain_pair(pair) {
            return false;
        }
        self.pairs.as_slice().binary_search(pair).is_ok()
    }

    #[inline(always)]
    pub(super) fn len(&self) -> usize {
        self.pairs.len()
    }

    #[inline(always)]
    pub(super) fn is_empty(&self) -> bool {
        self.pairs.is_empty()
    }

    pub(super) fn iter(&self) -> std::slice::Iter<'_, (Term, Term)> {
        self.pairs.iter()
    }

    #[inline(always)]
    pub(super) fn as_slice(&self) -> &[(Term, Term)] {
        self.pairs.as_slice()
    }

    pub(super) fn retain(&mut self, mut keep: impl FnMut(&(Term, Term)) -> bool) {
        let before = self.pairs.len();
        self.pairs.retain(&mut keep);
        if self.pairs.len() != before {
            let pairs = &self.pairs;
            self.flipped.retain(|&(b, a)| pairs.contains(&(a, b)));
            self.rebuild_bits();
            self.reset_gen = self.reset_gen.wrapping_add(1);
            self.insert_count = 0;
        }
    }

    pub(super) fn intersect(&mut self, other: &Self) -> bool {
        if self.pairs.stamp() == other.pairs.stamp() || self.pairs.is_empty() {
            return false;
        }
        let changed = self.pairs.intersect(&other.pairs);
        if changed {
            self.flipped.intersect(&other.flipped);
            self.rebuild_bits();
            self.reset_gen = self.reset_gen.wrapping_add(1);
            self.insert_count = 0;
        }
        changed
    }

    pub(super) fn merge_disjoint_sorted(&mut self, add: &[(Term, Term)]) {
        if add.is_empty() {
            return;
        }
        if add.len() == 1 {
            self.insert(add[0]);
            return;
        }
        self.pairs.merge_disjoint_sorted(add);
        let mut flipped_add: Vec<(Term, Term)> = add.iter().map(|&(a, b)| (b, a)).collect();
        flipped_add.sort_unstable();
        self.flipped.merge_disjoint_sorted(&flipped_add);
        for p in add {
            self.set_pair_bits(p);
        }
        if add.len() <= 16 {
            for p in add {
                self.record_insert(p, self.pairs.as_slice().binary_search(p).unwrap());
            }
        } else {
            self.reset_gen = self.reset_gen.wrapping_add(1);
            self.insert_count = 0;
        }
    }

    #[inline]
    pub(super) fn insert_from(&mut self, row: &mut Option<Row>, a: Term, c: Term) -> bool {
        let r = match row {
            Some(r) if r.from == a && r.stamp == self.pairs.stamp() => r,
            _ => row.insert(Row {
                from: a,
                span: if self.has_left(a) {
                    self.pairs.span(&a, |(x, _)| x)
                } else {
                    let pos = self.pairs.as_slice().partition_point(|&(x, _)| x < a);
                    pos..pos
                },
                stamp: self.pairs.stamp(),
            }),
        };
        let pairs = &self.pairs.as_slice()[r.span.clone()];
        match pairs.binary_search_by(|&(_, x)| x.cmp(&c)) {
            Ok(_) => false,
            Err(j) => {
                self.pairs.insert_at(r.span.start + j, (a, c));
                self.flipped.insert_disjoint((c, a));
                self.set_pair_bits(&(a, c));
                self.record_insert(&(a, c), r.span.start + j);
                r.span.end += 1;
                r.stamp = self.pairs.stamp();
                true
            }
        }
    }

    #[inline]
    pub(super) fn right_slice(&self, a: Term) -> &[(Term, Term)] {
        if !self.has_left(a) {
            return &[];
        }
        self.pairs.run(&a, |(x, _)| x)
    }

    #[inline]
    pub(super) fn left_slice(&self, b: Term) -> &[(Term, Term)] {
        if !self.has_right(b) {
            return &[];
        }
        self.flipped.run(&b, |(x, _)| x)
    }

    #[inline]
    pub(super) fn right_of(&self, a: Term) -> impl Iterator<Item = Term> + '_ {
        self.right_slice(a).iter().map(|&(_, b)| b)
    }

    #[inline]
    pub(super) fn left_of(&self, b: Term) -> impl Iterator<Item = Term> + '_ {
        self.left_slice(b).iter().map(|&(_, a)| a)
    }
}

pub(super) struct Row {
    from: Term,
    span: std::ops::Range<usize>,
    stamp: u64,
}

impl<'a> IntoIterator for &'a Rel {
    type Item = &'a (Term, Term);
    type IntoIter = std::slice::Iter<'a, (Term, Term)>;

    fn into_iter(self) -> Self::IntoIter {
        self.pairs.iter()
    }
}
