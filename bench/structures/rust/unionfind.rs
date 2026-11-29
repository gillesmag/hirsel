//! Union-find: the structure and its cases, matched to bench/structures/hirsel.
use crate::*;

/// Disjoint-set forest in one flat i32 array: a root holds minus its set
/// size, any other element its parent. Union by size, path halving.
pub struct Uf {
    data: Vec<i32>,
    sets: u32,
}

impl Uf {
    pub fn new(n: u32) -> Uf {
        Uf { data: vec![-1; n as usize], sets: n }
    }
    pub fn len(&self) -> u32 {
        self.data.len() as u32
    }
    pub fn sets(&self) -> u32 {
        self.sets
    }
    pub fn bytes(&self) -> u64 {
        (self.data.capacity() * 4) as u64
    }
    pub fn parent(&self, x: u32) -> u32 {
        let p = self.data[x as usize];
        if p < 0 { x } else { p as u32 }
    }
    pub fn find(&mut self, mut x: u32) -> u32 {
        loop {
            let p = self.data[x as usize];
            if p < 0 {
                return x;
            }
            let gp = self.data[p as usize];
            if gp < 0 {
                return p as u32;
            }
            self.data[x as usize] = gp;
            x = gp as u32;
        }
    }
    pub fn union(&mut self, a: u32, b: u32) -> bool {
        let mut ra = self.find(a);
        let mut rb = self.find(b);
        if ra == rb {
            return false;
        }
        if self.data[ra as usize] > self.data[rb as usize] {
            std::mem::swap(&mut ra, &mut rb);
        }
        self.data[ra as usize] += self.data[rb as usize];
        self.data[rb as usize] = ra as i32;
        self.sets -= 1;
        true
    }
    pub fn connected(&mut self, a: u32, b: u32) -> bool {
        self.find(a) == self.find(b)
    }
    pub fn set_size(&mut self, x: u32) -> u32 {
        let r = self.find(x);
        (-self.data[r as usize]) as u32
    }
}

// ---------------------------------------------------------------- cases

fn pair_at(salt: u64, j: u64, m: u64) -> (u32, u32) {
    let r = rnd(salt, j);
    (((r & 0xFFFF_FFFF) % m) as u32, ((r >> 32) % m) as u32)
}
fn tag(j: u64) -> u64 {
    (j & 1023) + 1
}
fn permutation(m: u64, salt: u64) -> Vec<u32> {
    let mut p: Vec<u32> = (0..m as u32).collect();
    let mut i = m;
    while i > 1 {
        let k = (rnd(salt, i - 1) % i) as usize;
        p.swap((i - 1) as usize, k);
        i -= 1;
    }
    p
}
/// (root, depth) through parent() only.
fn walk_root(uf: &Uf, x: u32) -> (u32, u32) {
    let (mut y, mut d) = (x, 0);
    loop {
        let p = uf.parent(y);
        if p == y {
            return (y, d);
        }
        d += 1;
        y = p;
    }
}

fn verify_fresh() -> u64 {
    let mut h = FOLD_INIT;
    let e = Uf::new(0);
    fold(&mut h, e.len() as u64);
    fold(&mut h, e.sets() as u64);
    let mut one = Uf::new(1);
    fold(&mut h, one.len() as u64);
    fold(&mut h, one.sets() as u64);
    fold(&mut h, (one.find(0) == 0) as u64);
    fold(&mut h, (one.parent(0) == 0) as u64);
    fold(&mut h, one.set_size(0) as u64);
    fold(&mut h, one.connected(0, 0) as u64);
    fold(&mut h, one.union(0, 0) as u64);
    fold(&mut h, one.sets() as u64);
    let c = 1000u32;
    for dir in 0..2 {
        let mut ch = Uf::new(c);
        for k in 0..c - 1 {
            let i = if dir == 0 { k } else { c - 2 - k };
            fold(&mut h, ch.union(i, i + 1) as u64);
        }
        fold(&mut h, ch.sets() as u64);
        fold(&mut h, ch.union(0, c - 1) as u64);
        fold(&mut h, ch.union(c / 2, c / 3) as u64);
        fold(&mut h, ch.set_size(c - 1) as u64);
        fold(&mut h, ch.connected(0, c - 1) as u64);
        fold(&mut h, ch.sets() as u64);
    }
    let b = 1024u32;
    let mut bt = Uf::new(b);
    let mut s = 1;
    while s < b {
        let mut i = 0;
        while i + s < b {
            let ra = walk_root(&bt, i).0;
            let rb = walk_root(&bt, i + s).0;
            fold(&mut h, bt.union(ra, rb) as u64);
            i += 2 * s;
        }
        fold(&mut h, bt.sets() as u64);
        s *= 2;
    }
    let (mut deep, mut dmax) = (0u32, 0u32);
    for x in 0..b {
        let (_, d) = walk_root(&bt, x);
        if d > dmax {
            dmax = d;
            deep = x;
        }
    }
    if dmax >= 2 {
        bt.find(deep);
    }
    fold(&mut h, bt.set_size(deep) as u64);
    fold(&mut h, bt.connected(0, b - 1) as u64);
    fold(&mut h, bt.union(b - 1, 0) as u64);
    fold(&mut h, bt.sets() as u64);
    h
}

fn verify_full(uf: &mut Uf) -> u64 {
    let mut h = FOLD_INIT;
    let m = uf.len();
    fold(&mut h, m as u64);
    fold(&mut h, uf.sets() as u64);
    let mut root = vec![0u32; m as usize];
    let (mut deep, mut dmax) = (0u32, 0u32);
    for x in 0..m {
        let (r, d) = walk_root(uf, x);
        root[x as usize] = r;
        if d > dmax {
            dmax = d;
            deep = x;
        }
    }
    if dmax >= 2 {
        uf.find(deep);
    }
    let mut cnt = vec![0u32; m as usize];
    let mut low = vec![0u32; m as usize];
    for x in 0..m {
        let f = uf.find(x) as usize;
        if cnt[f] == 0 {
            low[f] = x;
        }
        cnt[f] += 1;
    }
    for x in 0..m as usize {
        fold(&mut h, low[root[x] as usize] as u64);
    }
    for j in 0..(m as u64).min(65536) {
        let (a, b) = pair_at(11, j, m as u64);
        fold(&mut h, uf.set_size(a) as u64);
        fold(&mut h, uf.connected(a, b) as u64);
        let l = low[root[b as usize] as usize];
        uf.connected(l, b);
        fold(&mut h, l as u64);
    }
    if m > 0 {
        fold(&mut h, uf.connected(0, m - 1) as u64);
        fold(&mut h, uf.union(m - 1, m - 1) as u64);
        fold(&mut h, uf.sets() as u64);
    }
    fold(&mut h, verify_fresh());
    h
}

pub fn random_unions(n: u64, g: &mut Gate) -> Outcome {
    let pairs: Vec<(u32, u32)> = (0..n).map(|j| pair_at(1, j, n)).collect();
    let (mut acc, mut h) = (0u64, FOLD_INIT);
    for round in 0..4 {
        let mut uf = Uf::new(n as u32);
        let (a, _) = g.timed(|| {
            let mut acc = 0u64;
            for j in 0..n {
                let (a, b) = pairs[j as usize];
                if uf.union(a, b) {
                    acc += tag(j);
                }
            }
            acc
        });
        acc = acc.wrapping_add(a).wrapping_add(uf.sets() as u64);
        if round == 3 {
            let v = verify_full(&mut uf);
            fold(&mut h, v);
        }
    }
    Outcome { ops: 4 * n, checksum: acc, verify: h }
}

pub fn find_deep(n: u64, g: &mut Gate) -> Outcome {
    let cap = (n / 16).max(1);
    let p = permutation(n, 3);
    let q: Vec<u32> = (0..n).map(|j| (rnd(4, j) % n) as u32).collect();
    let mut r = vec![0u32; n as usize];
    let mut cur = vec![0u32; n as usize];
    let mut low = vec![0u32; n as usize];
    let (mut acc, mut h) = (0u64, FOLD_INIT);
    for round in 0..7 {
        let mut uf = Uf::new(n as u32);
        cur.copy_from_slice(&p);
        let mut s = 1;
        while s < cap {
            let mut i = 0;
            while i + s < n {
                let ra = cur[i as usize];
                uf.union(ra, cur[(i + s) as usize]);
                cur[i as usize] = uf.parent(ra);
                i += 2 * s;
            }
            s *= 2;
        }
        g.timed(|| {
            for j in 0..n as usize {
                r[j] = uf.find(q[j]);
            }
        });
        let mut x = n;
        while x > 0 {
            let f = uf.find((x - 1) as u32);
            low[f as usize] = (x - 1) as u32;
            x -= 1;
        }
        for j in 0..n {
            acc = acc.wrapping_add((low[r[j as usize] as usize] as u64) ^ (j & 1023));
        }
        acc = acc.wrapping_add(uf.sets() as u64);
        if round == 6 {
            let v = verify_full(&mut uf);
            fold(&mut h, v);
        }
    }
    Outcome { ops: 7 * n, checksum: acc, verify: h }
}

pub fn percolation(n: u64, g: &mut Gate) -> Outcome {
    let mut w = 1u64;
    while (w + 1) * (w + 1) <= n / 2 {
        w += 1;
    }
    let cells = w * w;
    let (top, bottom) = (cells as u32, (cells + 1) as u32);
    let order = permutation(cells, 10);
    let mut open = vec![false; cells as usize];
    let (mut op, mut a, mut b) = (Vec::new(), Vec::new(), Vec::new());
    for k in 0..cells {
        let c = order[k as usize] as u64;
        let (row, col) = (c / w, c % w);
        open[c as usize] = true;
        if row == 0 {
            op.push(0u8);
            a.push(c as u32);
            b.push(top);
        }
        if row + 1 == w {
            op.push(0);
            a.push(c as u32);
            b.push(bottom);
        }
        let nb = [c.wrapping_sub(w), c + w, c.wrapping_sub(1), c + 1];
        let ok = [row > 0, row + 1 < w, col > 0, col + 1 < w];
        for e in 0..4 {
            if ok[e] && open[nb[e] as usize] {
                op.push(0);
                a.push(c as u32);
                b.push(nb[e] as u32);
            }
        }
        if (k + 1) % w == 0 {
            op.push(1);
            a.push(top);
            b.push(bottom);
        }
    }
    let len = op.len() as u64;
    let (mut acc, mut h) = (0u64, FOLD_INIT);
    for round in 0..6 {
        let mut uf = Uf::new((cells + 2) as u32);
        let (s, _) = g.timed(|| {
            let mut acc = 0u64;
            for j in 0..op.len() {
                let yes = if op[j] == 0 { uf.union(a[j], b[j]) } else { uf.connected(a[j], b[j]) };
                if yes {
                    acc += tag(j as u64);
                }
            }
            acc
        });
        acc = acc.wrapping_add(s).wrapping_add(uf.sets() as u64);
        if round == 5 {
            let v = verify_full(&mut uf);
            fold(&mut h, v);
        }
    }
    Outcome { ops: 6 * len, checksum: acc, verify: h }
}

pub fn kruskal_small(n: u64, g: &mut Gate) -> Outcome {
    let v = n.min(4096);
    let e = 4 * v;
    let graphs = (n / e).max(1);
    let len = graphs * e;
    let edges: Vec<(u32, u32)> = (0..len).map(|j| pair_at(12, j, v)).collect();
    let (mut acc, mut h) = (0u64, FOLD_INIT);
    for pass in 0..20 {
        let mut ufs: Vec<Uf> = (0..graphs).map(|_| Uf::new(v as u32)).collect();
        let (s, _) = g.timed(|| {
            let mut acc = 0u64;
            for gi in 0..graphs {
                let uf = &mut ufs[gi as usize];
                for j in gi * e..(gi + 1) * e {
                    let (a, b) = edges[j as usize];
                    if uf.union(a, b) {
                        acc += tag(j);
                    }
                }
            }
            acc
        });
        acc = acc.wrapping_add(s);
        for uf in &ufs {
            acc = acc.wrapping_add(uf.sets() as u64);
        }
        if pass == 19 {
            let v = verify_full(&mut ufs[(graphs - 1) as usize]);
            fold(&mut h, v);
        }
    }
    Outcome { ops: 20 * len, checksum: acc, verify: h }
}

pub fn mixed_small(n: u64, g: &mut Gate) -> Outcome {
    let v = n.min(65536);
    let e = 2 * v;
    let streams = (n / e).max(1);
    let len = streams * e;
    let (mut op, mut a, mut b) = (Vec::new(), Vec::new(), Vec::new());
    for j in 0..len {
        let x = rnd(13, j);
        let pc = x % 100;
        a.push(((x >> 8) % v) as u32);
        b.push(((x >> 36) % v) as u32);
        op.push(if pc < 40 { 0u8 } else if pc < 90 { 1 } else { 2 });
    }
    let (mut acc, mut h) = (0u64, FOLD_INIT);
    for pass in 0..10 {
        let mut ufs: Vec<Uf> = (0..streams).map(|_| Uf::new(v as u32)).collect();
        let (s, _) = g.timed(|| {
            let mut acc = 0u64;
            for si in 0..streams {
                let uf = &mut ufs[si as usize];
                for j in si * e..(si + 1) * e {
                    let ju = j as usize;
                    match op[ju] {
                        0 => {
                            if uf.union(a[ju], b[ju]) {
                                acc += tag(j);
                            }
                        }
                        1 => {
                            if uf.connected(a[ju], b[ju]) {
                                acc += tag(j);
                            }
                        }
                        _ => acc += (uf.set_size(a[ju]) as u64) ^ (j & 1023),
                    }
                }
            }
            acc
        });
        acc = acc.wrapping_add(s);
        for uf in &ufs {
            acc = acc.wrapping_add(uf.sets() as u64);
        }
        if pass == 9 {
            let v = verify_full(&mut ufs[(streams - 1) as usize]);
            fold(&mut h, v);
        }
    }
    Outcome { ops: 10 * len, checksum: acc, verify: h }
}

pub fn layout(n: u64) -> (u64, u64) {
    let uf = Uf::new(n as u32);
    (uf.bytes(), uf.len() as u64)
}
