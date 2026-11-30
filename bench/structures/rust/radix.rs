//! Path-compressed byte trie and the upstream radix workloads.
use super::{fold, mix64, rnd, Gate, Outcome, FOLD_INIT};
use std::mem::{size_of, take};

const MAX_KEY: usize = 255;

// The first byte of each label lives in the parent's sorted edge array; the
// tail lives in the child. The tree holds neither whole keys nor a side index.
#[derive(Clone, Copy)]
struct Edge {
    byte: u8,
    child: u32,
}

#[derive(Default)]
struct Node {
    tail: Vec<u8>,
    edges: Vec<Edge>,
    count: u64,
    value: i64,
    terminal: bool,
}

#[derive(Default)]
struct Radix {
    nodes: Vec<Node>,
    free: Vec<u32>,
}

const ROOT: u32 = 0;

impl Radix {
    fn new() -> Self {
        Self {
            nodes: vec![Node::default()],
            free: Vec::new(),
        }
    }

    fn alloc(&mut self, node: Node) -> u32 {
        if let Some(x) = self.free.pop() {
            self.nodes[x as usize] = node;
            x
        } else {
            let x = u32::try_from(self.nodes.len()).unwrap();
            self.nodes.push(node);
            x
        }
    }

    fn at(&self, x: u32) -> &Node {
        &self.nodes[x as usize]
    }

    fn edit(&mut self, x: u32) -> &mut Node {
        &mut self.nodes[x as usize]
    }

    fn lower_bound(&self, x: u32, byte: u8) -> usize {
        let edges = &self.at(x).edges;
        let (mut lo, mut hi) = (0, edges.len());
        while lo < hi {
            let mid = (lo + hi) / 2;
            if edges[mid].byte < byte {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        lo
    }

    fn edge(&self, x: u32, byte: u8, slot: usize) -> Option<u32> {
        let edges = &self.at(x).edges;
        if slot < edges.len() && edges[slot].byte == byte {
            Some(edges[slot].child)
        } else {
            None
        }
    }

    fn insert(&mut self, key: &[u8], value: i64) -> bool {
        assert!(key.len() <= MAX_KEY);
        self.insert_at(ROOT, key, value)
    }

    fn insert_at(&mut self, x: u32, key: &[u8], value: i64) -> bool {
        let Some((&byte, rest)) = key.split_first() else {
            let node = self.edit(x);
            let added = !node.terminal;
            node.terminal = true;
            node.value = value;
            node.count += u64::from(added);
            return added;
        };
        let slot = self.lower_bound(x, byte);
        let added = if let Some(child) = self.edge(x, byte, slot) {
            let tail = &self.at(child).tail;
            let matched = common(tail, rest);
            let next = if matched == tail.len() {
                child
            } else {
                let split = Node {
                    tail: tail[..matched].to_vec(),
                    edges: vec![Edge {
                        byte: tail[matched],
                        child,
                    }],
                    count: self.at(child).count,
                    ..Node::default()
                };
                let tail = &mut self.edit(child).tail;
                let suffix = tail.len() - matched - 1;
                tail.copy_within(matched + 1.., 0);
                tail.truncate(suffix);
                let branch = self.alloc(split);
                self.edit(x).edges[slot].child = branch;
                branch
            };
            self.insert_at(next, &rest[matched..], value)
        } else {
            let leaf = self.alloc(Node {
                tail: rest.to_vec(),
                count: 1,
                value,
                terminal: true,
                ..Node::default()
            });
            self.edit(x).edges.insert(slot, Edge { byte, child: leaf });
            true
        };
        self.edit(x).count += u64::from(added);
        added
    }

    fn remove(&mut self, key: &[u8]) -> bool {
        self.remove_at(ROOT, key)
    }

    fn remove_at(&mut self, x: u32, key: &[u8]) -> bool {
        if let Some((&byte, rest)) = key.split_first() {
            let slot = self.lower_bound(x, byte);
            let Some(child) = self.edge(x, byte, slot) else {
                return false;
            };
            let tail = &self.at(child).tail;
            if !rest.starts_with(tail) || !self.remove_at(child, &rest[tail.len()..]) {
                return false;
            }
            if self.at(child).count == 0 {
                self.edit(x).edges.remove(slot);
                *self.edit(child) = Node::default();
                self.free.push(child);
            }
        } else if self.at(x).terminal {
            self.edit(x).terminal = false;
        } else {
            return false;
        }
        self.edit(x).count -= 1;
        // Promote the sole child into this arena slot, preserving the parent link.
        let node = self.at(x);
        if x != ROOT && !node.terminal && node.edges.len() == 1 {
            let edge = node.edges[0];
            let mut promoted = take(self.edit(edge.child));
            let mut tail = take(&mut self.edit(x).tail);
            tail.push(edge.byte);
            tail.extend_from_slice(&promoted.tail);
            promoted.tail = tail;
            *self.edit(x) = promoted;
            self.free.push(edge.child);
        }
        true
    }

    // Return the subtree beneath the last byte, even if it lands in a label.
    // The second result records whether the subtree's node represents the key exactly.
    fn locate(&self, mut key: &[u8]) -> Option<(u32, bool)> {
        let mut x = ROOT;
        while let Some((&byte, rest)) = key.split_first() {
            x = self.edge(x, byte, self.lower_bound(x, byte))?;
            let tail = &self.at(x).tail;
            let matched = common(tail, rest);
            if matched == rest.len() {
                return Some((x, matched == tail.len()));
            }
            if matched != tail.len() {
                return None;
            }
            key = &rest[matched..];
        }
        Some((x, true))
    }

    fn get(&self, key: &[u8]) -> Option<i64> {
        let (x, exact) = self.locate(key)?;
        let node = self.at(x);
        (exact && node.terminal).then_some(node.value)
    }

    fn longest(&self, mut key: &[u8]) -> Option<(u64, i64)> {
        let (mut x, mut len, mut best) = (ROOT, 0, None);
        loop {
            let node = self.at(x);
            if node.terminal {
                best = Some((len, node.value));
            }
            let Some((&byte, rest)) = key.split_first() else {
                break;
            };
            let Some(child) = self.edge(x, byte, self.lower_bound(x, byte)) else {
                break;
            };
            let tail = &self.at(child).tail;
            if !rest.starts_with(tail) {
                break;
            }
            len += tail.len() as u64 + 1;
            key = &rest[tail.len()..];
            x = child;
        }
        best
    }

    fn prefix_count(&self, key: &[u8]) -> u64 {
        self.locate(key).map_or(0, |(x, _)| self.at(x).count)
    }

    fn prefix_values(&self, key: &[u8], out: &mut [i64], limit: usize) -> usize {
        if limit == 0 {
            return 0;
        }
        self.locate(key)
            .map_or(0, |(x, _)| self.values_at(x, &mut out[..limit]))
    }

    fn values_at(&self, x: u32, out: &mut [i64]) -> usize {
        let node = self.at(x);
        let mut used = 0;
        if node.terminal {
            out[0] = node.value;
            used = 1;
        }
        for edge in &node.edges {
            if used == out.len() {
                break;
            }
            used += self.values_at(edge.child, &mut out[used..]);
        }
        used
    }

    fn height(&self, x: u32) -> u64 {
        self.at(x)
            .edges
            .iter()
            .map(|e| 1 + self.height(e.child))
            .max()
            .unwrap_or(0)
    }

    fn node_count(&self) -> u64 {
        (self.nodes.len() - self.free.len()) as u64
    }

    fn bytes_held(&self) -> u64 {
        let slots =
            self.nodes.capacity() * size_of::<Node>() + self.free.capacity() * size_of::<u32>();
        let labels_and_edges: usize = self
            .nodes
            .iter()
            .map(|node| node.tail.capacity() + node.edges.capacity() * size_of::<Edge>())
            .sum();
        (slots + labels_and_edges) as u64
    }
}

fn common(a: &[u8], b: &[u8]) -> usize {
    let end = a.len().min(b.len());
    let mut i = 0;
    while i < end && a[i] == b[i] {
        i += 1;
    }
    i
}

// The upstream stream mixes binary and textual path segments and decimal
// tails. Flat byte and offset buffers keep generation out of the op loop.
#[derive(Default)]
struct Keys {
    bytes: Vec<u8>,
    ends: Vec<usize>,
}

impl Keys {
    fn new() -> Self {
        Self {
            bytes: Vec::new(),
            ends: vec![0],
        }
    }

    fn seal(&mut self) {
        self.ends.push(self.bytes.len());
    }

    fn len(&self) -> usize {
        self.ends.len() - 1
    }

    fn at(&self, i: usize) -> &[u8] {
        &self.bytes[self.ends[i]..self.ends[i + 1]]
    }
}

fn binary(group: u64) -> bool {
    group == 3 || group == 14
}

fn segment(out: &mut Vec<u8>, bin: bool, level: u64, digit: u64) {
    let r = rnd(100 + level, digit);
    for i in 0..2 + r % 7 {
        let letter = match i {
            0 => digit >> 3,
            1 => digit & 7,
            _ => (r >> (5 * i + 3)) % 26,
        } as u8;
        out.push(if !bin {
            b'a' + letter
        } else if letter & 1 == 0 {
            letter / 2
        } else {
            255 - letter / 2
        });
    }
}

fn decimal(out: &mut Vec<u8>, mut r: u64) {
    let mut buf = [0; 20];
    let mut from = buf.len();
    loop {
        from -= 1;
        buf[from] = b'0' + (r % 10) as u8;
        r /= 10;
        if r == 0 {
            break;
        }
    }
    out.extend_from_slice(&buf[from..]);
}

fn key(out: &mut Vec<u8>, i: u64) {
    let group = i % 16;
    let mut rest = i / 16;
    let bin = binary(group);
    segment(out, bin, 0, group);
    for level in 1..=group % 4 {
        out.push(b'/');
        segment(out, bin, level, rest % 32);
        rest /= 32;
    }
    if rest != 0 {
        out.push(b'/');
        decimal(out, rest);
    }
}

fn workload(n: usize) -> Keys {
    let mut keys = Keys::new();
    for i in 0..n {
        key(&mut keys.bytes, i as u64);
        keys.seal();
    }
    keys
}

fn val(i: usize) -> i64 {
    mix64(i as u64 ^ 0x5DEECE66D) as i64
}

fn fill(tree: &mut Radix, keys: &Keys, n: usize) {
    for i in 0..n {
        tree.insert(keys.at(i), val(i));
    }
}

fn permutation(n: usize, salt: u64) -> Vec<usize> {
    let mut out: Vec<_> = (0..n).collect();
    for i in (2..=n).rev() {
        out.swap(i - 1, (rnd(salt, i as u64) % i as u64) as usize);
    }
    out
}

fn add(acc: &mut u64, n: u64) {
    *acc = acc.wrapping_add(n);
}

fn get_sum(t: &Radix, key: &[u8], acc: &mut u64) {
    if let Some(v) = t.get(key) {
        add(acc, (v as u64).wrapping_add(1));
    }
}

fn longest_sum(t: &Radix, key: &[u8], acc: &mut u64) {
    if let Some((len, v)) = t.longest(key) {
        add(acc, (v as u64).wrapping_add(len << 40));
    }
}

fn values_sum(t: &Radix, key: &[u8], out: &mut [i64], acc: &mut u64) {
    let got = t.prefix_values(key, out, out.len());
    add(acc, got as u64);
    for (i, &value) in out[..got].iter().enumerate() {
        add(acc, value as u64 ^ i as u64);
    }
}

fn fold_match(t: &Radix, key: &[u8], h: &mut u64) {
    let best = t.longest(key);
    fold(h, u64::from(best.is_some()));
    let (len, value) = best.unwrap_or_default();
    fold(h, len);
    fold(h, value as u64);
}

fn fold_get(t: &Radix, key: &[u8], h: &mut u64) {
    let got = t.get(key);
    fold(h, u64::from(got.is_some()));
    fold(h, got.unwrap_or(0) as u64);
}

// Independent, hand-derived checks for a prefix ending inside an edge, a
// replacement that must not change order, and an edge surviving a chain of merges.
fn small_tree() -> u64 {
    let mut t = Radix::new();
    let words: [&[u8]; 7] = [
        b"romane",
        b"romanus",
        b"romulus",
        b"rubens",
        b"ruber",
        b"rubicon",
        b"rubicundus",
    ];
    for (i, word) in words.iter().enumerate() {
        t.insert(word, i as i64 + 1);
    }
    t.insert(b"rom", 10);
    t.insert(b"ro", 11);
    assert!(!t.insert(b"ro", 12));
    let mut out = [0; 9];
    let got = t.prefix_values(b"r", &mut out, 9);
    assert_eq!(out[..got], [12, 10, 1, 2, 3, 4, 5, 6, 7]);
    assert_eq!(t.longest(b"romb"), Some((3, 10)));
    for word in [
        &b"romulus"[..],
        b"rom",
        b"ro",
        b"ruber",
        b"romane",
        b"romanus",
        b"rubens",
        b"rubicon",
    ] {
        t.remove(word);
    }
    assert_eq!(t.longest(b"rubicundusx"), Some((10, 7)));
    t.remove(b"rubicundus");
    t.insert(b"", i64::MIN);
    t.insert(b"a", i64::MAX);
    assert_eq!(t.longest(b"b"), Some((0, i64::MIN)));
    t.remove(b"");
    assert_eq!(t.get(b"a"), Some(i64::MAX));
    let mut h = FOLD_INIT;
    fold(&mut h, t.prefix_count(b""));
    h
}

fn verify(t: &mut Radix, n: usize) -> u64 {
    let mut h = FOLD_INIT;
    let len = t.prefix_count(b"");
    fold(&mut h, len);
    fold(&mut h, t.node_count());
    fold(&mut h, t.height(ROOT));
    let mut all = vec![0; len as usize + 1];
    let limit = all.len();
    let got = t.prefix_values(b"", &mut all, limit);
    for &v in &all[..got] {
        fold(&mut h, v as u64);
    }
    drop(all);
    let mut buf = [0; 4097];
    let mut k = Vec::new();
    for j in 0..64 {
        k.clear();
        key(&mut k, rnd(101, j) % (2 * n as u64));
        fold_get(t, &k, &mut h);
        let len = k.len();
        k.push(b'/');
        decimal(&mut k, rnd(102, j) % 1000);
        fold_match(t, &k, &mut h);
        k.truncate((rnd(103, j) % (len as u64 + 1)) as usize);
        let count = t.prefix_count(&k);
        fold(&mut h, count);
        let got = t.prefix_values(&k, &mut buf, 16);
        for &v in &buf[..got] {
            fold(&mut h, v as u64);
        }
        if count < 4096 {
            let got = t.prefix_values(&k, &mut buf, 4097);
            for &v in &buf[..got] {
                fold(&mut h, v as u64);
            }
        }
    }
    fold(&mut h, u64::from(t.get(b"").is_some()));
    fold(&mut h, u64::from(t.insert(b"", i64::MIN)));
    fold(&mut h, u64::from(t.insert(b"", i64::MAX)));
    fold(&mut h, t.get(b"").unwrap_or(0) as u64);
    k.clear();
    key(&mut k, n as u64);
    k.push(b'~');
    fold_match(t, &k, &mut h);
    fold_match(t, b"", &mut h);
    fold(&mut h, t.prefix_count(b""));
    fold(&mut h, t.prefix_count(b""));
    for _ in 0..2 {
        fold(&mut h, u64::from(t.remove(b"")));
    }
    fold(&mut h, u64::from(t.get(b"").is_some()));

    let zeros = [0; MAX_KEY];
    let ones = [255; MAX_KEY];
    let alternating: [u8; 32] = std::array::from_fn(|i| if i % 2 == 0 { 0 } else { 255 });
    k.clear();
    key(&mut k, 0);
    k.push(0);
    let special: [&[u8]; 8] = [
        &zeros[..1],
        &ones[..1],
        &zeros[..64],
        &zeros,
        &ones,
        &alternating,
        &k,
        &k[..1],
    ];
    let values = [i64::MIN, i64::MAX, -1, 0, 1, i64::MIN + 1, 42, -42];
    for (key, val) in special.iter().zip(values) {
        fold(&mut h, u64::from(t.insert(key, val)));
    }
    fold(&mut h, t.prefix_count(b""));
    fold(&mut h, t.node_count());
    fold(&mut h, t.height(ROOT));
    for key in &special {
        fold_get(t, key, &mut h);
    }
    for key in [&zeros[..], &zeros[..200], &ones[..254], &[0, 1]] {
        fold_match(t, key, &mut h);
    }
    for key in [&zeros[..1], &ones[..1], &zeros[..64], &zeros[..65]] {
        fold(&mut h, t.prefix_count(key));
    }
    for key in [&zeros[..1], &ones[..1]] {
        let got = t.prefix_values(key, &mut buf, 8);
        fold(&mut h, got as u64);
        for &v in &buf[..got] {
            fold(&mut h, v as u64);
        }
    }
    for (i, key) in special.iter().enumerate() {
        fold(&mut h, u64::from(t.insert(key, i as i64)));
    }
    for _ in 0..2 {
        for key in &special {
            fold(&mut h, u64::from(t.remove(key)));
        }
    }

    k.clear();
    key(&mut k, 1);
    k.push(b'!');
    let same = k.clone();
    fold(&mut h, u64::from(t.insert(&k, 77)));
    k.fill(b'x');
    assert_eq!(t.get(&same), Some(77));
    fold(&mut h, u64::from(t.remove(&same)));
    fold(&mut h, small_tree());
    h
}

fn query_keys(case: &str, keys: &Keys, n: usize) -> Keys {
    let mut q = Keys::new();
    if case == "scan" {
        q.seal();
        for group in 0..16 {
            segment(&mut q.bytes, binary(group), 0, group);
            q.seal();
        }
        for group in (0..16).filter(|group| group % 4 != 0) {
            for digit in 0..32 {
                segment(&mut q.bytes, binary(group), 0, group);
                q.bytes.push(b'/');
                segment(&mut q.bytes, binary(group), 1, digit);
                q.seal();
            }
        }
        return q;
    }
    let salt = match case {
        "get_miss" => 4,
        "longest_prefix" => 5,
        "prefix_count" => 6,
        "autocomplete" => 7,
        _ => panic!("unknown radix query"),
    };
    let size = n as u64;
    for j in 0..size {
        let r = rnd(salt, j);
        let i = r % size;
        match case {
            "get_miss" => match (r >> 32) % 3 {
                0 => {
                    q.bytes.extend_from_slice(keys.at(i as usize));
                    q.bytes.extend_from_slice(b"/0");
                }
                1 => {
                    q.bytes.extend_from_slice(keys.at(i as usize));
                    *q.bytes.last_mut().unwrap() = b'.';
                }
                _ => key(&mut q.bytes, size + i),
            },
            "longest_prefix" => {
                key(&mut q.bytes, r % (2 * size));
                match (r >> 40) % 4 {
                    1 => decimal(&mut q.bytes, 100 + (r >> 48) % 900),
                    2 => {
                        q.bytes.push(b'/');
                        decimal(&mut q.bytes, 10 + (r >> 48) % 90);
                    }
                    3 => q.bytes.extend_from_slice(&[0, 255]),
                    _ => {}
                }
            }
            _ => {
                let key = keys.at(i as usize);
                let cut = if case == "prefix_count" {
                    (r >> 32) as usize % (key.len() + 1)
                } else {
                    1 + (r >> 32) as usize % key.len()
                };
                q.bytes.extend_from_slice(&key[..cut]);
            }
        }
        q.seal();
    }
    q
}

fn queries(case: &str, tree: &Radix, keys: &Keys, n: usize, gate: &mut Gate) -> (u64, u64) {
    let mut acc = 0;
    let ops = if case == "get_hit" {
        let indices: Vec<_> = (0..n as u64)
            .map(|j| (rnd(3, j) % n as u64) as usize)
            .collect();
        gate.timed(|| {
            for i in indices.iter().copied() {
                get_sum(tree, keys.at(i), &mut acc);
            }
        });
        n
    } else {
        let q = query_keys(case, keys, n);
        match case {
            "get_miss" => {
                gate.timed(|| {
                    for i in 0..q.len() {
                        get_sum(tree, q.at(i), &mut acc);
                    }
                });
                n
            }
            "longest_prefix" => {
                gate.timed(|| {
                    for i in 0..q.len() {
                        longest_sum(tree, q.at(i), &mut acc);
                    }
                });
                n
            }
            "prefix_count" => {
                gate.timed(|| {
                    for _ in 0..4 {
                        for i in 0..q.len() {
                            add(&mut acc, tree.prefix_count(q.at(i)));
                        }
                    }
                });
                4 * n
            }
            "autocomplete" | "scan" => {
                let (passes, limit) = if case == "scan" { (8, n) } else { (2, 8) };
                let mut out = vec![0; limit];
                gate.timed(|| {
                    for _ in 0..passes {
                        for i in 0..q.len() {
                            values_sum(tree, q.at(i), &mut out, &mut acc);
                        }
                    }
                });
                passes * q.len()
            }
            _ => unreachable!(),
        }
    };
    (ops as u64, acc)
}

const GET: u8 = 0;
const LONGEST: u8 = 1;
const COUNT: u8 = 2;
const VALUES: u8 = 3;
const INSERT: u8 = 4;
const REMOVE: u8 = 5;

struct Op {
    kind: u8,
    index: usize,
    value: i64,
}

fn mixed(tree: &mut Radix, keys: &Keys, n: usize, gate: &mut Gate) -> (u64, u64) {
    let mut queries = Keys::new();
    let mut ops = Vec::with_capacity(n);
    for j in 0..n as u64 {
        let r = rnd(9, j);
        let mut i = ((r >> 8) % (2 * n as u64)) as usize;
        let p = r % 100;
        let mut value = 0;
        let kind = match p {
            0..60 => GET,
            60..80 => {
                let k = keys.at(i);
                i = queries.len();
                if p < 70 {
                    queries.bytes.extend_from_slice(k);
                    queries.bytes.push(b'/');
                    decimal(&mut queries.bytes, 10 + (r >> 48) % 90);
                } else {
                    queries.bytes.extend_from_slice(&k[..k.len() - 1]);
                }
                queries.seal();
                if p < 70 {
                    LONGEST
                } else if p < 75 {
                    COUNT
                } else {
                    VALUES
                }
            }
            80..90 => {
                value = mix64(r) as i64;
                INSERT
            }
            _ => REMOVE,
        };
        ops.push(Op {
            kind,
            index: i,
            value,
        });
    }
    let mut acc = 0;
    let mut out = [0; 4];
    gate.timed(|| {
        for &Op { kind, index, value } in &ops {
            match kind {
                GET => get_sum(tree, keys.at(index), &mut acc),
                LONGEST => longest_sum(tree, queries.at(index), &mut acc),
                COUNT => add(&mut acc, tree.prefix_count(queries.at(index))),
                VALUES => values_sum(tree, queries.at(index), &mut out, &mut acc),
                INSERT => add(&mut acc, u64::from(tree.insert(keys.at(index), value))),
                _ => add(&mut acc, u64::from(tree.remove(keys.at(index)))),
            }
        }
    });
    (n as u64, acc)
}

fn churn(tree: &mut Radix, keys: &Keys, n: usize, gate: &mut Gate) -> (u64, u64) {
    let ops: Vec<_> = (0..3 * n as u64)
        .map(|j| {
            let r = rnd(10, j);
            let index = ((r >> 1) % keys.len() as u64) as usize;
            if r & 1 == 1 {
                Op {
                    kind: INSERT,
                    index,
                    value: mix64(r) as i64,
                }
            } else {
                Op {
                    kind: REMOVE,
                    index,
                    value: 0,
                }
            }
        })
        .collect();
    let mut acc = 0;
    gate.timed(|| {
        for &Op { kind, index, value } in &ops {
            let k = keys.at(index);
            let changed = if kind == INSERT {
                tree.insert(k, value)
            } else {
                tree.remove(k)
            };
            add(&mut acc, u64::from(changed));
        }
    });
    (ops.len() as u64, acc)
}

pub(super) fn run(case: &str, n: u64, gate: &mut Gate) -> Outcome {
    let n = usize::try_from(n).unwrap();
    let seeds = if case == "churn" { n.min(16_384) } else { n };
    let keys = workload(if case == "mixed" || case == "churn" {
        2 * seeds
    } else {
        seeds
    });
    let mut tree = Radix::new();
    if case != "insert" {
        fill(&mut tree, &keys, seeds);
    }
    let (ops, checksum) = match case {
        "insert" => {
            let order = permutation(n, 1);
            let values: Vec<_> = order.iter().copied().map(val).collect();
            let mut acc = 0;
            gate.timed(|| {
                for (&i, &v) in order.iter().zip(&values) {
                    add(&mut acc, u64::from(tree.insert(keys.at(i), v)));
                }
            });
            (n as u64, acc)
        }
        "remove" => {
            let order = permutation(n, 8);
            let mut acc = 0;
            gate.timed(|| {
                for i in order.iter().copied() {
                    add(&mut acc, u64::from(tree.remove(keys.at(i))));
                }
            });
            (n as u64, acc)
        }
        "mixed" => mixed(&mut tree, &keys, n, gate),
        "churn" => churn(&mut tree, &keys, n, gate),
        _ => queries(case, &tree, &keys, n, gate),
    };
    let mut h = verify(&mut tree, n);
    if case == "remove" {
        for i in 0..n.min(100) {
            fold(&mut h, u64::from(tree.insert(keys.at(i), val(i))));
        }
        fold(&mut h, verify(&mut tree, n));
    }
    Outcome {
        ops,
        checksum,
        verify: h,
    }
}

pub(super) fn layout(n: u64) -> (u64, u64) {
    let mut tree = Radix::new();
    let n = usize::try_from(n).unwrap();
    fill(&mut tree, &workload(n), n);
    (tree.bytes_held(), tree.prefix_count(b""))
}
