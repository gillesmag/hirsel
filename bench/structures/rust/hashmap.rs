//! Hash map: the structure and its cases, matched to bench/structures/hirsel.
use crate::*;

const HASH: u64 = 0x9E3779B97F4A7C15;
const NONE: usize = usize::MAX;

/// Linear probing, one flat table of parallel key and value arrays. Key 0
/// marks an empty slot except at `zero_slot`, the slot that holds key 0.
/// Deletion shifts later entries back, so there are no tombstones.
pub struct Map {
    keys: Vec<i64>,
    vals: Vec<i64>,
    len: usize,
    shift: u32,
    mask: usize,
    zero_slot: usize,
}

impl Map {
    pub fn new() -> Map {
        Map { keys: vec![0; 16], vals: vec![0; 16], len: 0, shift: 60, mask: 15, zero_slot: NONE }
    }
    pub fn len(&self) -> usize {
        self.len
    }
    pub fn capacity(&self) -> usize {
        self.keys.len()
    }
    pub fn bytes(&self) -> u64 {
        (self.keys.capacity() * 8 + self.vals.capacity() * 8) as u64
    }
    fn home(&self, k: i64) -> usize {
        ((k as u64).wrapping_mul(HASH) >> self.shift) as usize
    }
    fn is_empty_slot(&self, i: usize) -> bool {
        self.keys[i] == 0 && i != self.zero_slot
    }
    /// (true, slot of k) or (false, first empty slot on k's sequence).
    fn probe(&self, k: i64) -> (bool, usize) {
        if k == 0 && self.zero_slot != NONE {
            return (true, self.zero_slot);
        }
        let mut i = self.home(k);
        loop {
            let kk = self.keys[i];
            if kk == 0 && i != self.zero_slot {
                return (false, i);
            }
            if kk == k {
                return (true, i);
            }
            i = (i + 1) & self.mask;
        }
    }
    fn grow(&mut self) {
        let cap = self.keys.len() * 2;
        let old_keys = std::mem::replace(&mut self.keys, vec![0; cap]);
        let old_vals = std::mem::replace(&mut self.vals, vec![0; cap]);
        let old_zero = self.zero_slot;
        self.zero_slot = NONE;
        self.shift -= 1;
        self.mask = cap - 1;
        for i in 0..old_keys.len() {
            let k = old_keys[i];
            if k != 0 || i == old_zero {
                let (_, slot) = self.probe(k);
                self.keys[slot] = k;
                self.vals[slot] = old_vals[i];
                if k == 0 {
                    self.zero_slot = slot;
                }
            }
        }
    }
    pub fn insert(&mut self, k: i64, v: i64) -> bool {
        let (found, mut slot) = self.probe(k);
        if found {
            self.vals[slot] = v;
            return false;
        }
        if (self.len + 1) * 8 > self.keys.len() * 7 {
            self.grow();
            slot = self.probe(k).1;
        }
        self.keys[slot] = k;
        self.vals[slot] = v;
        if k == 0 {
            self.zero_slot = slot;
        }
        self.len += 1;
        true
    }
    pub fn get(&self, k: i64) -> Option<i64> {
        let (found, slot) = self.probe(k);
        if found { Some(self.vals[slot]) } else { None }
    }
    pub fn remove(&mut self, k: i64) -> bool {
        let (found, mut i) = self.probe(k);
        if !found {
            return false;
        }
        if i == self.zero_slot {
            self.zero_slot = NONE;
        }
        self.keys[i] = 0;
        let mut j = (i + 1) & self.mask;
        while !self.is_empty_slot(j) {
            let h = self.home(self.keys[j]);
            if (j.wrapping_sub(h) & self.mask) >= (j.wrapping_sub(i) & self.mask) {
                self.keys[i] = self.keys[j];
                self.vals[i] = self.vals[j];
                if j == self.zero_slot {
                    self.zero_slot = i;
                }
                self.keys[j] = 0;
                i = j;
            }
            j = (j + 1) & self.mask;
        }
        self.len -= 1;
        true
    }
    pub fn scan(&self, ks: &mut Vec<i64>, vs: &mut Vec<i64>) {
        ks.clear();
        vs.clear();
        for i in 0..self.keys.len() {
            if !self.is_empty_slot(i) {
                ks.push(self.keys[i]);
                vs.push(self.vals[i]);
            }
        }
    }
}

// ---------------------------------------------------------------- cases

const EDGE: [i64; 5] = [0, -1, 1, i64::MIN, i64::MAX];

fn fold_get(h: &mut u64, m: &Map, k: i64) {
    match m.get(k) {
        Some(v) => {
            fold(h, 1);
            fold(h, v as u64)
        }
        None => {
            fold(h, 0);
            fold(h, 0)
        }
    }
}

fn verify_full(n: u64, m: &mut Map) -> u64 {
    let mut h = FOLD_INIT;
    fold(&mut h, m.len() as u64);
    let (mut ks, mut vs) = (Vec::new(), Vec::new());
    m.scan(&mut ks, &mut vs);
    fold(&mut h, ks.len() as u64);
    let (mut sum, mut xr) = (0u64, 0u64);
    for i in 0..ks.len() {
        let e = mix64(ks[i] as u64 ^ mix64(vs[i] as u64));
        sum = sum.wrapping_add(e);
        xr ^= e;
    }
    fold(&mut h, sum);
    fold(&mut h, xr);
    for j in 0..64 {
        fold_get(&mut h, m, key_at(rnd(101, j) % (2 * n)));
    }
    for k in EDGE {
        let got = m.get(k);
        fold(&mut h, got.is_some() as u64);
        fold(&mut h, got.unwrap_or(0) as u64);
        if got.is_some() {
            continue;
        }
        fold(&mut h, m.insert(k, 7) as u64);
        fold(&mut h, m.get(k).unwrap_or(0) as u64);
        fold(&mut h, m.insert(k, 9) as u64);
        fold(&mut h, m.get(k).unwrap_or(0) as u64);
        fold(&mut h, m.len() as u64);
        fold(&mut h, m.remove(k) as u64);
        fold(&mut h, m.remove(k) as u64);
        fold(&mut h, m.get(k).is_some() as u64);
    }
    fold(&mut h, m.len() as u64);
    h
}

fn fill(m: &mut Map, count: u64) {
    for i in 0..count {
        let k = key_at(i);
        m.insert(k, val_of(k));
    }
}

pub fn insert(n: u64, g: &mut Gate) -> Outcome {
    let ks: Vec<i64> = (0..n).map(key_at).collect();
    let vs: Vec<i64> = ks.iter().map(|&k| val_of(k)).collect();
    let (mut acc, mut h) = (0u64, FOLD_INIT);
    for round in 0..2 {
        let mut m = Map::new();
        let (a, _) = g.timed(|| {
            let mut a = 0u64;
            for i in 0..n as usize {
                a += m.insert(ks[i], vs[i]) as u64;
            }
            a
        });
        acc = acc.wrapping_add(a);
        fold(&mut h, m.len() as u64);
        fold(&mut h, m.capacity() as u64);
        if round == 1 {
            let v = verify_full(n, &mut m);
            fold(&mut h, v);
        }
    }
    Outcome { ops: 2 * n, checksum: acc, verify: h }
}

pub fn get(n: u64, hit: bool, g: &mut Gate) -> Outcome {
    let passes = if hit { 8 } else { 4 };
    let mut m = Map::new();
    fill(&mut m, n);
    let q: Vec<i64> = (0..n).map(|j| if hit { key_at(rnd(3, j) % n) } else { key_at(n + j) }).collect();
    let (acc, _) = g.timed(|| {
        let mut acc = 0u64;
        for _ in 0..passes {
            for &k in &q {
                if let Some(v) = m.get(k) {
                    acc = acc.wrapping_add((v as u64).wrapping_add(1));
                }
            }
        }
        acc
    });
    Outcome { ops: passes * n, checksum: acc, verify: verify_full(n, &mut m) }
}

fn run_ops(m: &mut Map, op: &[u8], a: &[i64], b: &[i64]) -> u64 {
    let mut acc = 0u64;
    for j in 0..op.len() {
        match op[j] {
            0 => {
                if let Some(v) = m.get(a[j]) {
                    acc = acc.wrapping_add((v as u64).wrapping_add(1));
                }
            }
            1 => acc += m.insert(a[j], b[j]) as u64,
            _ => acc += m.remove(a[j]) as u64,
        }
    }
    acc
}

pub fn mixed(n: u64, g: &mut Gate) -> Outcome {
    let mut m = Map::new();
    fill(&mut m, n);
    let (mut op, mut a, mut b) = (Vec::new(), Vec::new(), Vec::new());
    for j in 0..n {
        let r = rnd(9, j);
        let p = r % 100;
        a.push(key_at((r >> 8) % (2 * n)));
        if p < 70 {
            op.push(0u8);
            b.push(0);
        } else if p < 85 {
            op.push(1);
            b.push((mix64(r) | 1) as i64);
        } else {
            op.push(2);
            b.push(0);
        }
    }
    let (acc, _) = g.timed(|| {
        let mut acc = 0u64;
        for _ in 0..4 {
            acc = acc.wrapping_add(run_ops(&mut m, &op, &a, &b));
        }
        acc
    });
    Outcome { ops: 4 * n, checksum: acc, verify: verify_full(n, &mut m) }
}

pub fn churn(n: u64, g: &mut Gate) -> Outcome {
    let mut m = Map::new();
    let domain = (n / 4).max(1);
    let count = 2 * n;
    let (mut op, mut a, mut b) = (Vec::new(), Vec::new(), Vec::new());
    for j in 0..count {
        let r = rnd(10, j);
        let p = r % 100;
        let grow = (j * 8 / count) % 2 == 0;
        let insert_below = if grow { 75 } else { 5 };
        a.push(key_at((r >> 8) % domain));
        if p < insert_below {
            op.push(1u8);
            b.push((mix64(r) | 1) as i64);
        } else if p < 80 {
            op.push(2);
            b.push(0);
        } else {
            op.push(0);
            b.push(0);
        }
    }
    let (acc, _) = g.timed(|| {
        let mut acc = 0u64;
        for _ in 0..2 {
            acc = acc.wrapping_add(run_ops(&mut m, &op, &a, &b));
        }
        acc
    });
    Outcome { ops: 2 * count, checksum: acc, verify: verify_full(n, &mut m) }
}

pub fn layout(n: u64) -> (u64, u64) {
    let mut m = Map::new();
    fill(&mut m, n);
    (m.bytes(), m.len() as u64)
}
