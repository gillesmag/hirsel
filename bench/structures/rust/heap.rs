//! Binary heap: the structure and its cases, matched to bench/structures/hirsel.
use crate::*;

#[derive(Clone, Copy)]
pub struct Entry {
    pub key: i64,
    pub value: i64,
}
fn less(a: Entry, b: Entry) -> bool {
    a.key < b.key || (a.key == b.key && a.value < b.value)
}

/// Array-based binary min-heap; position i has children 2i+1 and 2i+2.
pub struct Heap {
    a: Vec<Entry>,
}

impl Heap {
    pub fn new() -> Heap {
        Heap { a: Vec::new() }
    }
    pub fn build(ks: &[i64], vs: &[i64]) -> Heap {
        let mut a = Vec::with_capacity(ks.len());
        for i in 0..ks.len() {
            a.push(Entry { key: ks[i], value: vs[i] });
        }
        let mut h = Heap { a };
        let mut i = h.a.len() / 2;
        while i > 0 {
            i -= 1;
            let e = h.a[i];
            h.sift_down(i, e);
        }
        h
    }
    pub fn len(&self) -> usize {
        self.a.len()
    }
    pub fn bytes(&self) -> u64 {
        (self.a.capacity() * 16) as u64
    }
    pub fn slot(&self, i: usize) -> Entry {
        self.a[i]
    }
    fn sift_down(&mut self, mut i: usize, e: Entry) {
        let n = self.a.len();
        loop {
            let mut c = 2 * i + 1;
            if c >= n {
                break;
            }
            if c + 1 < n && less(self.a[c + 1], self.a[c]) {
                c += 1;
            }
            if less(self.a[c], e) {
                self.a[i] = self.a[c];
                i = c;
            } else {
                break;
            }
        }
        self.a[i] = e;
    }
    pub fn push(&mut self, key: i64, value: i64) {
        let e = Entry { key, value };
        let mut i = self.a.len();
        self.a.push(e);
        while i > 0 {
            let p = (i - 1) / 2;
            if less(e, self.a[p]) {
                self.a[i] = self.a[p];
                i = p;
            } else {
                break;
            }
        }
        self.a[i] = e;
    }
    pub fn peek(&self) -> Option<Entry> {
        if self.a.is_empty() { None } else { Some(self.a[0]) }
    }
    pub fn pop(&mut self) -> Option<Entry> {
        let last = self.a.pop()?;
        if self.a.is_empty() {
            return Some(last);
        }
        let top = self.a[0];
        self.sift_down(0, last);
        Some(top)
    }
    pub fn replace(&mut self, key: i64, value: i64) -> Option<Entry> {
        if self.a.is_empty() {
            self.push(key, value);
            return None;
        }
        let top = self.a[0];
        self.sift_down(0, Entry { key, value });
        Some(top)
    }
    pub fn push_pop(&mut self, key: i64, value: i64) -> Entry {
        let e = Entry { key, value };
        if self.a.is_empty() || !less(self.a[0], e) {
            return e;
        }
        let top = self.a[0];
        self.sift_down(0, e);
        top
    }
}

// ---------------------------------------------------------------- cases

const EDGE: [(i64, i64); 8] = [
    (i64::MIN, 5), (i64::MAX, 0), (i64::MIN, -5), (0, 0),
    (i64::MIN, -5), (-1, i64::MIN), (i64::MAX, i64::MAX), (i64::MIN, i64::MIN),
];

fn take(acc: u64, j: u64, e: Entry) -> u64 {
    acc.wrapping_add((e.key as u64 ^ j).wrapping_add(e.value as u64 ^ (j << 32)))
}
fn fold_entry(h: &mut u64, e: Option<Entry>) {
    let e = e.unwrap_or(Entry { key: 0, value: 0 });
    fold(h, e.key as u64);
    fold(h, e.value as u64);
}

fn verify_full(hp: &mut Heap) -> u64 {
    let mut h = FOLD_INIT;
    let len = hp.len() as u64;
    fold(&mut h, len);
    let (mut sum, mut xr) = (0u64, 0u64);
    for i in 0..hp.len() {
        let e = hp.slot(i);
        let x = mix64(e.key as u64 ^ mix64(e.value as u64));
        sum = sum.wrapping_add(x);
        xr ^= x;
    }
    fold(&mut h, sum);
    fold(&mut h, xr);
    let t = hp.peek();
    fold(&mut h, t.is_some() as u64);
    if t.is_some() {
        fold_entry(&mut h, t);
    }
    for (k, v) in EDGE {
        hp.push(k, v);
    }
    fold(&mut h, hp.len() as u64);
    fold_entry(&mut h, hp.peek());
    let takes = (len + 8).min(72);
    for _ in 0..takes {
        let t = hp.pop();
        fold(&mut h, t.is_some() as u64);
        fold_entry(&mut h, t);
    }
    fold(&mut h, hp.len() as u64);
    let t = hp.replace(i64::MIN, i64::MIN);
    fold(&mut h, t.is_some() as u64);
    if t.is_some() {
        fold_entry(&mut h, t);
    }
    fold_entry(&mut h, hp.replace(i64::MAX, i64::MAX));
    fold_entry(&mut h, Some(hp.push_pop(i64::MIN, i64::MIN)));
    fold_entry(&mut h, Some(hp.push_pop(i64::MAX, i64::MAX)));
    fold(&mut h, hp.len() as u64);
    if len + 8 <= 72 {
        while let Some(e) = hp.pop() {
            fold_entry(&mut h, Some(e));
        }
        fold(&mut h, hp.len() as u64);
        fold(&mut h, hp.peek().is_some() as u64);
        fold(&mut h, hp.pop().is_some() as u64);
        fold_entry(&mut h, Some(hp.push_pop(3, 4)));
        fold(&mut h, hp.len() as u64);
        fold(&mut h, hp.replace(1, 2).is_some() as u64);
        hp.push(1, 1);
        fold_entry(&mut h, hp.pop());
        fold(&mut h, hp.len() as u64);
    }
    h
}

fn random_entries(n: u64) -> (Vec<i64>, Vec<i64>) {
    let ks: Vec<i64> = (0..n).map(key_at).collect();
    let vs = ks.iter().map(|&k| val_of(k)).collect();
    (ks, vs)
}

pub fn push_random(n: u64, g: &mut Gate) -> Outcome {
    let (ks, vs) = random_entries(n);
    let (mut acc, mut h) = (0u64, FOLD_INIT);
    for round in 0..8 {
        let mut hp = Heap::new();
        g.timed(|| {
            for i in 0..n as usize {
                hp.push(ks[i], vs[i]);
            }
        });
        acc = acc.wrapping_add(hp.len() as u64);
        fold_entry(&mut h, hp.peek());
        if round == 7 {
            let v = verify_full(&mut hp);
            fold(&mut h, v);
        }
    }
    Outcome { ops: 8 * n, checksum: acc, verify: h }
}

pub fn pop_all(n: u64, g: &mut Gate) -> Outcome {
    let (ks, vs) = random_entries(n);
    let mut hp = Heap::build(&ks, &vs);
    let (acc, _) = g.timed(|| {
        let mut acc = 0u64;
        for j in 0..n {
            let e = hp.pop().unwrap_or(Entry { key: 0, value: 0 });
            acc = take(acc, j, e);
        }
        acc
    });
    Outcome { ops: n, checksum: acc, verify: verify_full(&mut hp) }
}

pub fn hold(n: u64, use_replace: bool, g: &mut Gate) -> Outcome {
    let step = 4096u64;
    let span = n * step;
    let ahead = span / 8 + 1;
    let (mut ks, mut vs, mut nk, mut nv) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    for i in 0..n {
        let r = rnd(4, i);
        ks.push((r % span) as i64);
        vs.push((mix64(r) | 1) as i64);
    }
    for j in 0..n {
        let r = rnd(5, j);
        nk.push(((j + 1) * step + r % ahead) as i64);
        nv.push((mix64(r) | 1) as i64);
    }
    let mut hp = Heap::build(&ks, &vs);
    let (acc, _) = g.timed(|| {
        let mut acc = 0u64;
        for j in 0..n as usize {
            if use_replace {
                let e = hp.replace(nk[j], nv[j]).unwrap_or(Entry { key: 0, value: 0 });
                acc = take(acc, j as u64, e);
            } else {
                let e = hp.pop().unwrap_or(Entry { key: 0, value: 0 });
                acc = take(acc, j as u64, e);
                hp.push(nk[j], nv[j]);
            }
        }
        acc
    });
    Outcome { ops: n, checksum: acc, verify: verify_full(&mut hp) }
}

pub fn merge(n: u64, g: &mut Gate) -> Outcome {
    let k = n.min(4096);
    let per = 4 * n / k;
    let mut rk = vec![0i64; (k * per) as usize];
    let mut pos = vec![0u64; k as usize];
    let mut end = vec![0u64; k as usize];
    let mut hp = Heap::new();
    for r in 0..k {
        let mut key = rnd(6, r) % 1024;
        for i in 0..per {
            rk[(r * per + i) as usize] = key as i64;
            key += rnd(7, r * per + i) % 1024 + 1;
        }
        hp.push(rk[(r * per) as usize], r as i64);
        pos[r as usize] = r * per + 1;
        end[r as usize] = (r + 1) * per;
    }
    let count = k * per;
    let (acc, _) = g.timed(|| {
        let mut acc = 0u64;
        for j in 0..count {
            let top = hp.peek().unwrap_or(Entry { key: 0, value: 0 });
            let r = top.value as usize;
            let e = if pos[r] < end[r] {
                let e = hp.replace(rk[pos[r] as usize], r as i64);
                pos[r] += 1;
                e
            } else {
                hp.pop()
            };
            acc = take(acc, j, e.unwrap_or(Entry { key: 0, value: 0 }));
        }
        acc
    });
    Outcome { ops: count, checksum: acc, verify: verify_full(&mut hp) }
}

pub fn layout(n: u64) -> (u64, u64) {
    let (ks, vs) = random_entries(n);
    let hp = Heap::build(&ks, &vs);
    (hp.bytes(), hp.len() as u64)
}
