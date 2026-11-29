//! B-tree: the structure and its cases, matched to bench/structures/hirsel.
use crate::*;

pub const MAX_KEYS: usize = 31;
const MIN_KEYS: usize = 15;
const NONE: u32 = u32::MAX;

/// A node of minimum degree 16 with its entries and child links inline.
#[derive(Clone, Copy)]
pub struct Node {
    keys: [i64; MAX_KEYS],
    vals: [i64; MAX_KEYS],
    children: [u32; MAX_KEYS + 1],
    n: u32,
    leaf: bool,
}

/// Classic B-tree (CLRS 18): entries in every node, nodes in one arena
/// with a free list, no sibling or parent links.
pub struct BTree {
    nodes: Vec<Node>,
    free: Vec<u32>,
    root: u32,
    len: usize,
    height: usize,
}

impl BTree {
    pub fn new() -> BTree {
        BTree { nodes: Vec::new(), free: Vec::new(), root: NONE, len: 0, height: 0 }
    }
    pub fn len(&self) -> usize {
        self.len
    }
    pub fn bytes(&self) -> u64 {
        (self.nodes.capacity() * std::mem::size_of::<Node>() + self.free.capacity() * 4) as u64
    }
    fn alloc(&mut self, leaf: bool) -> u32 {
        let node = Node { keys: [0; MAX_KEYS], vals: [0; MAX_KEYS], children: [0; MAX_KEYS + 1], n: 0, leaf };
        match self.free.pop() {
            Some(i) => {
                self.nodes[i as usize] = node;
                i
            }
            None => {
                self.nodes.push(node);
                (self.nodes.len() - 1) as u32
            }
        }
    }
    /// First position whose key is not below `k`.
    fn lower_bound(&self, x: u32, k: i64) -> usize {
        let node = &self.nodes[x as usize];
        let (mut lo, mut hi) = (0usize, node.n as usize);
        while lo < hi {
            let mid = (lo + hi) / 2;
            if node.keys[mid] < k {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        lo
    }
    pub fn get(&self, k: i64) -> Option<i64> {
        let mut x = self.root;
        if x == NONE {
            return None;
        }
        loop {
            let i = self.lower_bound(x, k);
            let node = &self.nodes[x as usize];
            if i < node.n as usize && node.keys[i] == k {
                return Some(node.vals[i]);
            }
            if node.leaf {
                return None;
            }
            x = node.children[i];
        }
    }
    fn split_child(&mut self, x: u32, i: usize) {
        let y = self.nodes[x as usize].children[i];
        let leaf = self.nodes[y as usize].leaf;
        let z = self.alloc(leaf);
        let (yu, zu, xu) = (y as usize, z as usize, x as usize);
        for j in 0..MIN_KEYS {
            self.nodes[zu].keys[j] = self.nodes[yu].keys[j + MIN_KEYS + 1];
            self.nodes[zu].vals[j] = self.nodes[yu].vals[j + MIN_KEYS + 1];
        }
        if !leaf {
            for j in 0..MIN_KEYS + 1 {
                self.nodes[zu].children[j] = self.nodes[yu].children[j + MIN_KEYS + 1];
            }
        }
        self.nodes[zu].n = MIN_KEYS as u32;
        self.nodes[yu].n = MIN_KEYS as u32;
        let n = self.nodes[xu].n as usize;
        let mut j = n;
        while j > i {
            self.nodes[xu].keys[j] = self.nodes[xu].keys[j - 1];
            self.nodes[xu].vals[j] = self.nodes[xu].vals[j - 1];
            self.nodes[xu].children[j + 1] = self.nodes[xu].children[j];
            j -= 1;
        }
        self.nodes[xu].keys[i] = self.nodes[yu].keys[MIN_KEYS];
        self.nodes[xu].vals[i] = self.nodes[yu].vals[MIN_KEYS];
        self.nodes[xu].children[i + 1] = z;
        self.nodes[xu].n = (n + 1) as u32;
    }
    pub fn insert(&mut self, k: i64, v: i64) -> bool {
        if self.root == NONE {
            let r = self.alloc(true);
            self.nodes[r as usize].keys[0] = k;
            self.nodes[r as usize].vals[0] = v;
            self.nodes[r as usize].n = 1;
            self.root = r;
            self.len = 1;
            self.height = 1;
            return true;
        }
        if self.nodes[self.root as usize].n as usize == MAX_KEYS {
            let s = self.alloc(false);
            self.nodes[s as usize].children[0] = self.root;
            self.root = s;
            self.split_child(s, 0);
            self.height += 1;
        }
        let mut x = self.root;
        loop {
            let mut i = self.lower_bound(x, k);
            let xu = x as usize;
            let n = self.nodes[xu].n as usize;
            if i < n && self.nodes[xu].keys[i] == k {
                self.nodes[xu].vals[i] = v;
                return false;
            }
            if self.nodes[xu].leaf {
                let mut j = n;
                while j > i {
                    self.nodes[xu].keys[j] = self.nodes[xu].keys[j - 1];
                    self.nodes[xu].vals[j] = self.nodes[xu].vals[j - 1];
                    j -= 1;
                }
                self.nodes[xu].keys[i] = k;
                self.nodes[xu].vals[i] = v;
                self.nodes[xu].n = (n + 1) as u32;
                self.len += 1;
                return true;
            }
            let c = self.nodes[xu].children[i];
            if self.nodes[c as usize].n as usize == MAX_KEYS {
                self.split_child(x, i);
                let median = self.nodes[xu].keys[i];
                if k == median {
                    self.nodes[xu].vals[i] = v;
                    return false;
                }
                if k > median {
                    i += 1;
                }
            }
            x = self.nodes[xu].children[i];
        }
    }
    /// Merge child i+1 of x and the separator key i into child i.
    fn merge(&mut self, x: u32, i: usize) {
        let xu = x as usize;
        let l = self.nodes[xu].children[i] as usize;
        let r = self.nodes[xu].children[i + 1];
        let ru = r as usize;
        let ln = self.nodes[l].n as usize;
        let rn = self.nodes[ru].n as usize;
        self.nodes[l].keys[ln] = self.nodes[xu].keys[i];
        self.nodes[l].vals[ln] = self.nodes[xu].vals[i];
        for j in 0..rn {
            self.nodes[l].keys[ln + 1 + j] = self.nodes[ru].keys[j];
            self.nodes[l].vals[ln + 1 + j] = self.nodes[ru].vals[j];
        }
        if !self.nodes[l].leaf {
            for j in 0..rn + 1 {
                self.nodes[l].children[ln + 1 + j] = self.nodes[ru].children[j];
            }
        }
        self.nodes[l].n = (ln + 1 + rn) as u32;
        let n = self.nodes[xu].n as usize;
        for j in i..n - 1 {
            self.nodes[xu].keys[j] = self.nodes[xu].keys[j + 1];
            self.nodes[xu].vals[j] = self.nodes[xu].vals[j + 1];
            self.nodes[xu].children[j + 1] = self.nodes[xu].children[j + 2];
        }
        self.nodes[xu].n = (n - 1) as u32;
        self.free.push(r);
    }
    /// Restore the minimum of child i of x after a removal below it.
    fn fix_child(&mut self, x: u32, i: usize) {
        let xu = x as usize;
        let c = self.nodes[xu].children[i] as usize;
        if self.nodes[c].n as usize >= MIN_KEYS {
            return;
        }
        let n = self.nodes[xu].n as usize;
        let leaf = self.nodes[c].leaf;
        if i > 0 && self.nodes[self.nodes[xu].children[i - 1] as usize].n as usize > MIN_KEYS {
            let l = self.nodes[xu].children[i - 1] as usize;
            let cn = self.nodes[c].n as usize;
            let ln = self.nodes[l].n as usize;
            let mut j = cn;
            while j > 0 {
                self.nodes[c].keys[j] = self.nodes[c].keys[j - 1];
                self.nodes[c].vals[j] = self.nodes[c].vals[j - 1];
                j -= 1;
            }
            if !leaf {
                let mut j = cn + 1;
                while j > 0 {
                    self.nodes[c].children[j] = self.nodes[c].children[j - 1];
                    j -= 1;
                }
                self.nodes[c].children[0] = self.nodes[l].children[ln];
            }
            self.nodes[c].keys[0] = self.nodes[xu].keys[i - 1];
            self.nodes[c].vals[0] = self.nodes[xu].vals[i - 1];
            self.nodes[xu].keys[i - 1] = self.nodes[l].keys[ln - 1];
            self.nodes[xu].vals[i - 1] = self.nodes[l].vals[ln - 1];
            self.nodes[l].n = (ln - 1) as u32;
            self.nodes[c].n = (cn + 1) as u32;
        } else if i < n && self.nodes[self.nodes[xu].children[i + 1] as usize].n as usize > MIN_KEYS {
            let r = self.nodes[xu].children[i + 1] as usize;
            let cn = self.nodes[c].n as usize;
            let rn = self.nodes[r].n as usize;
            self.nodes[c].keys[cn] = self.nodes[xu].keys[i];
            self.nodes[c].vals[cn] = self.nodes[xu].vals[i];
            if !leaf {
                self.nodes[c].children[cn + 1] = self.nodes[r].children[0];
            }
            self.nodes[xu].keys[i] = self.nodes[r].keys[0];
            self.nodes[xu].vals[i] = self.nodes[r].vals[0];
            for j in 0..rn - 1 {
                self.nodes[r].keys[j] = self.nodes[r].keys[j + 1];
                self.nodes[r].vals[j] = self.nodes[r].vals[j + 1];
            }
            if !leaf {
                for j in 0..rn {
                    self.nodes[r].children[j] = self.nodes[r].children[j + 1];
                }
            }
            self.nodes[r].n = (rn - 1) as u32;
            self.nodes[c].n = (cn + 1) as u32;
        } else if i < n {
            self.merge(x, i);
        } else {
            self.merge(x, i - 1);
        }
    }
    fn remove_max(&mut self, x: u32) -> (i64, i64) {
        let xu = x as usize;
        let n = self.nodes[xu].n as usize;
        if self.nodes[xu].leaf {
            self.nodes[xu].n = (n - 1) as u32;
            return (self.nodes[xu].keys[n - 1], self.nodes[xu].vals[n - 1]);
        }
        let e = self.remove_max(self.nodes[xu].children[n]);
        self.fix_child(x, n);
        e
    }
    fn remove_from(&mut self, x: u32, k: i64) -> bool {
        let i = self.lower_bound(x, k);
        let xu = x as usize;
        let n = self.nodes[xu].n as usize;
        if i < n && self.nodes[xu].keys[i] == k {
            if self.nodes[xu].leaf {
                for j in i..n - 1 {
                    self.nodes[xu].keys[j] = self.nodes[xu].keys[j + 1];
                    self.nodes[xu].vals[j] = self.nodes[xu].vals[j + 1];
                }
                self.nodes[xu].n = (n - 1) as u32;
            } else {
                let (pk, pv) = self.remove_max(self.nodes[xu].children[i]);
                self.nodes[xu].keys[i] = pk;
                self.nodes[xu].vals[i] = pv;
                self.fix_child(x, i);
            }
            return true;
        }
        if self.nodes[xu].leaf {
            return false;
        }
        let removed = self.remove_from(self.nodes[xu].children[i], k);
        if removed {
            self.fix_child(x, i);
        }
        removed
    }
    pub fn remove(&mut self, k: i64) -> bool {
        if self.root == NONE || !self.remove_from(self.root, k) {
            return false;
        }
        self.len -= 1;
        let r = self.root as usize;
        if self.nodes[r].n == 0 {
            self.free.push(self.root);
            if self.nodes[r].leaf {
                self.root = NONE;
            } else {
                self.root = self.nodes[r].children[0];
            }
            self.height -= 1;
        }
        true
    }
    /// Push the next entries with lo <= key <= hi; true once done.
    fn range_from(&self, x: u32, lo: i64, hi: i64, limit: usize, out: &mut Vec<(i64, i64)>) -> bool {
        let mut i = self.lower_bound(x, lo);
        let node = &self.nodes[x as usize];
        let n = node.n as usize;
        loop {
            if !node.leaf && self.range_from(node.children[i], lo, hi, limit, out) {
                return true;
            }
            if i == n {
                return false;
            }
            if node.keys[i] > hi {
                return true;
            }
            out.push((node.keys[i], node.vals[i]));
            if out.len() == limit {
                return true;
            }
            i += 1;
        }
    }
    pub fn range(&self, lo: i64, hi: i64, limit: usize, out: &mut Vec<(i64, i64)>) -> usize {
        out.clear();
        if lo <= hi && limit > 0 && self.root != NONE {
            self.range_from(self.root, lo, hi, limit, out);
        }
        out.len()
    }
}

// ---------------------------------------------------------------- cases

fn sat_add(a: i64, span: i64) -> i64 {
    if a > i64::MAX - span { i64::MAX } else { a + span }
}
fn fold_get(h: &mut u64, t: &BTree, k: i64) {
    match t.get(k) {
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
fn fold_range(h: &mut u64, out: &[(i64, i64)]) {
    fold(h, out.len() as u64);
    for &(k, v) in out {
        fold(h, k as u64);
        fold(h, v as u64);
    }
}

fn verify_full(n: u64, t: &BTree) -> u64 {
    let mut h = FOLD_INIT;
    let len = t.len() as u64;
    fold(&mut h, len);
    let mut out = Vec::new();
    t.range(i64::MIN, i64::MAX, (len + 1) as usize, &mut out);
    fold_range(&mut h, &out);
    for j in 0..64 {
        fold_get(&mut h, t, key_at(rnd(101, j) % (2 * n)));
    }
    let span = (i64::MAX / (len + 64) as i64) * 16;
    for j in 0..32 {
        let lo = rnd(102, j) as i64;
        t.range(lo, sat_add(lo, span), 8, &mut out);
        fold_range(&mut h, &out);
    }
    t.range(-5, 5, 8, &mut out);
    fold_range(&mut h, &out);
    fold(&mut h, t.range(5, 4, 8, &mut out) as u64);
    fold(&mut h, t.range(i64::MIN, i64::MAX, 0, &mut out) as u64);
    h
}

fn filled(n: u64) -> BTree {
    let mut t = BTree::new();
    for i in 0..n {
        let k = key_at(i);
        t.insert(k, val_of(k));
    }
    t
}

pub fn insert_random(n: u64, g: &mut Gate) -> Outcome {
    let ks: Vec<i64> = (0..n).map(key_at).collect();
    let vs: Vec<i64> = ks.iter().map(|&k| val_of(k)).collect();
    let mut t = BTree::new();
    let (acc, _) = g.timed(|| {
        let mut acc = 0u64;
        for i in 0..ks.len() {
            acc += t.insert(ks[i], vs[i]) as u64;
        }
        acc
    });
    Outcome { ops: n, checksum: acc, verify: verify_full(n, &t) }
}

pub fn get_hit(n: u64, g: &mut Gate) -> Outcome {
    let t = filled(n);
    let q: Vec<i64> = (0..n).map(|j| key_at(rnd(3, j) % n)).collect();
    let (acc, _) = g.timed(|| {
        let mut acc = 0u64;
        for &k in &q {
            if let Some(v) = t.get(k) {
                acc = acc.wrapping_add((v as u64).wrapping_add(1));
            }
        }
        acc
    });
    Outcome { ops: n, checksum: acc, verify: verify_full(n, &t) }
}

pub fn range_short(n: u64, g: &mut Gate) -> Outcome {
    let t = filled(n);
    let mut sorted: Vec<i64> = (0..n).map(key_at).collect();
    sorted.sort_unstable();
    let span = n.min(100);
    let q = (n / 10).max(1);
    let (mut lo, mut hi) = (Vec::new(), Vec::new());
    for j in 0..q {
        let start = (rnd(5, j) % (n - span + 1)) as usize;
        lo.push(sorted[start]);
        hi.push(sorted[start + span as usize - 1]);
    }
    let mut out = Vec::with_capacity(128);
    let (acc, _) = g.timed(|| {
        let mut acc = 0u64;
        for j in 0..q as usize {
            let c = t.range(lo[j], hi[j], 128, &mut out);
            acc = acc.wrapping_add(c as u64);
            for &(k, v) in &out {
                acc = acc.wrapping_add(k as u64).wrapping_add(v as u64);
            }
        }
        acc
    });
    Outcome { ops: q, checksum: acc, verify: verify_full(n, &t) }
}

pub fn delete_random(n: u64, g: &mut Gate) -> Outcome {
    let mut t = filled(n);
    let m = n / 2;
    let d: Vec<i64> = (0..m).map(|j| key_at(2 * j + 1)).collect();
    let (acc, _) = g.timed(|| {
        let mut acc = 0u64;
        for &k in &d {
            acc += t.remove(k) as u64;
        }
        acc
    });
    let mut h = verify_full(n, &t);
    for i in 0..n {
        fold_get(&mut h, &t, key_at(i));
    }
    for j in 0..16 {
        fold(&mut h, t.remove(key_at(n + j)) as u64);
    }
    if n >= 2 {
        fold(&mut h, t.remove(key_at(1)) as u64);
    }
    fold(&mut h, t.len() as u64);
    Outcome { ops: m, checksum: acc, verify: h }
}

pub fn mixed(n: u64, g: &mut Gate) -> Outcome {
    let mut t = filled(n);
    let span = (i64::MAX / (n + 64) as i64) * 64;
    let (mut op, mut a, mut b) = (Vec::new(), Vec::new(), Vec::new());
    for j in 0..n {
        let r = rnd(9, j);
        let p = r % 100;
        let k = key_at((r >> 8) % (2 * n));
        a.push(k);
        if p < 70 {
            op.push(0u8);
            b.push(0);
        } else if p < 82 {
            op.push(1);
            b.push((mix64(r) | 1) as i64);
        } else if p < 94 {
            op.push(2);
            b.push(0);
        } else {
            op.push(3);
            b.push(sat_add(k, span));
        }
    }
    let mut out = Vec::with_capacity(64);
    let (acc, _) = g.timed(|| {
        let mut acc = 0u64;
        for j in 0..op.len() {
            match op[j] {
                0 => {
                    if let Some(v) = t.get(a[j]) {
                        acc = acc.wrapping_add((v as u64).wrapping_add(1));
                    }
                }
                1 => acc += t.insert(a[j], b[j]) as u64,
                2 => acc += t.remove(a[j]) as u64,
                _ => {
                    let c = t.range(a[j], b[j], 64, &mut out);
                    acc = acc.wrapping_add(c as u64);
                    for &(k, v) in &out {
                        acc = acc.wrapping_add(k as u64).wrapping_add(v as u64);
                    }
                }
            }
        }
        acc
    });
    Outcome { ops: n, checksum: acc, verify: verify_full(n, &t) }
}

pub fn layout(n: u64) -> (u64, u64) {
    let t = filled(n);
    (t.bytes(), t.len() as u64)
}
