//! Shared source for failure-site counts and native/compute execution.
pub const SOURCE: &str = r#"
fn word(b: Bytes, mut at: u64) -> u64 {
    if list.len(b) < at + 8u64 { return 0 }
    let raw: u64 = list.word_be(b, at)
    at += 8u64
    raw ^ at
}

fn header(b: Bytes, prefix: Bytes) -> u64 {
    let n = list.len(prefix)
    let end = n + 44
    if list.len(b) < end + 10 + 48 { return 0 }
    for i in 0 .. n {
        if b[i] != prefix[i] { return 0 }
    }
    let a: u32 = list.word_be(b, n + 32)
    let c: u64 = list.word_be(b, n + 36)
    let part = list.slice(b, 0, end)
    let d: u64 = list.word_be(b, end)
    let e: u16 = list.word_be(b, end + 8)
    list.len(part) ^ int.widen(a) ^ c ^ d ^ int.widen(e)
}

fn four(b: Bytes, p: u64) -> u64 {
    let a: u64 = int.widen(b[p])
    let c: u64 = int.widen(b[p + 1])
    let d: u64 = int.widen(b[p + 2])
    let e: u64 = int.widen(b[p + 3])
    a | (c << 8) | (d << 16) | (e << 24)
}

fn guarded(b: Bytes, p: u64, end: u64) -> u64 {
    if end - p < 4 { return 0 }
    let n = four(b, p)
    if end - p - 4 < n { return 0 }
    p + 4 + n
}

fn single(b: Bytes, p: u64) -> u64 {
    if p + 32 <= list.len(b) {
        let x: u64 = int.widen(b[p])
        return (p + 32) ^ x
    }
    0
}

fn private_read(b: Bytes, p: u64) -> u64 { int.widen(b[p]) }

pub fn public_read(b: Bytes, p: u64) -> u64 { int.widen(b[p]) }

fn via_private(b: Bytes, p: u64) -> u64 {
    if p + 32 > list.len(b) { return 0 }
    let x = private_read(b, p)
    (p + 32) ^ x
}

fn via_public(b: Bytes, p: u64) -> u64 {
    if p + 32 > list.len(b) { return 0 }
    let x = public_read(b, p)
    (p + 32) ^ x
}

fn reset(mut b: Bytes) { list.clear(mut b) }

fn changed(p: u64) -> u64 {
    let mut b: Bytes = list.with_capacity(8)
    list.push(mut b, 7)
    if p < list.len(b) {
        reset(mut b)
        return int.widen(b[p])
    }
    0
}

resource type Marker { id: u64, d: u64 } drop(t) {
    let _ = 100 / t.d
}

fn cleanup(p: u64) -> u64 {
    match Marker(id: 7, d: 0) {
        Ok(r) => p + r.id,
        Error(_) => 0,
    }
}

fn set_cursor(mut at: u64, next: u64) { at = next }

fn moved_word(b: Bytes, mut at: u64, next: u64, call: bool) -> u64 {
    if at + 8 > list.len(b) { return 0 }
    if call { set_cursor(mut at, next) } else { at = next }
    let raw: u64 = list.word_be(b, at)
    at += 8
    raw ^ at
}

fn products(a: u64, b: u64, stride: u64) -> u64 {
    let end = stride * b
    if a < b {
        let start = a * stride
        if start + stride <= end { return start }
    }
    if a <= b { return stride * a }
    a * stride
}

fn count(start: u64, stop: u64) -> u64 {
    let mut i = start
    while i < stop {
        if i == 7 { return i }
        i += 32
    }
    i
}

fn inclusive(start: u64) -> u64 {
    let mut acc = 0u64
    for i in start ..= 18446744073709551615u64 { acc ^= i }
    acc
}

fn cycle(n: u64) -> u64 {
    let mut pos = 0u64
    for _ in 0u64 .. n {
        pos += 1
        if pos == 8 { pos = 0 }
    }
    pos
}

fn write_prefix(stop: u64) -> u64 {
    let mut xs: List[u64] = list.with_capacity(4)
    for i in 0u64 .. 4u64 {
        list.push(mut xs, i + 1)
        if i == stop { break }
        xs[i] += 10
    }
    let mut acc = 0u64
    for i in 0u64 .. list.len(xs) { acc = acc * 100 + xs[i] }
    acc
}

fn charged(budget: u64) -> u64 {
    let ran = bound steps budget {
        let mut i = 0u64
        while i < 128 { i += 32 }
        i
    }
    match ran { Ok(n) => n, Error(e) => 1000u64 + e.steps }
}

fn mixed_read(b: Bytes, p: u64) -> u64 { int.widen(b[p]) }

fn mixed(b: Bytes, p: u64, safe: bool) -> u64 {
    if safe && p < list.len(b) { return mixed_read(b, p) }
    mixed_read(b, p)
}

fn mixed_direct(b: Bytes, p: u64) -> u64 {
    if p < list.len(b) { return mixed_read(b, p) }
    mixed_read(b, p)
}

fn mixed_reset(p: u64) -> u64 {
    let mut b: Bytes = list.with_capacity(8)
    list.push(mut b, 7)
    if p < list.len(b) {
        reset(mut b)
        return mixed_read(b, p)
    }
    0
}

fn mixed_cleanup(b: Bytes, p: u64) -> u64 {
    match Marker(id: 7, d: 0) {
        Ok(r) => mixed_read(b, p + r.id),
        Error(_) => 0,
    }
}

fn distance(lo: u64, hi: u64) -> u64 { hi - lo }

fn ordered(lo: u64, hi: u64) -> u64 {
    if lo > hi { return 0 }
    distance(lo, hi)
}

fn next(p: u64) -> u64 { p + 1 }

fn increment(p: u64, limit: u64) -> u64 {
    if p < limit { return next(p) }
    next(p)
}

fn paid_read(b: Bytes, p: u64, budget: u64) -> u64 {
    if p >= list.len(b) { return 0 }
    let ran = bound steps budget { mixed_read(b, p) }
    match ran { Ok(n) => n, Error(e) => 1000u64 + e.steps }
}

fn grid(b: Bytes, base: u64, h: u64, w: u64, stride: u64) -> u64 {
    if w > stride { return 0 }
    if base + h * stride > list.len(b) { return 0 }
    let mut acc = 0u64
    for y in 0u64 .. h {
        for x in 0u64 .. w {
            acc ^= int.widen(b[base + y * stride + x])
        }
    }
    acc
}

fn tile(mut b: Bytes, base: u64, h: u64, w: u64, stride: u64, y: u64, x: u64) -> u64 {
    if w > stride { return 0 }
    if base + h * stride > list.len(b) { return 0 }
    if y >= h { return 0 }
    if x + 1 >= w { return 0 }
    let row = base + y * stride
    b[row + x] = 9
    b[row + x + 1] = 11
    int.widen(b[row + (x + 1)])
}

fn section(b: Bytes, base: u64, y: u64, stride: u64, x: u64, w: u64, total: u64) -> u64 {
    if base + total > list.len(b) { return 0 }
    let row = y * stride
    if row + w > total { return 0 }
    if x >= w { return 0 }
    int.widen(b[base + row + x])
}

fn outside(b: Bytes, y: u64, stride: u64, x: u64) -> u64 {
    if 4 * stride > list.len(b) { return 0 }
    if y >= 4 { return 0 }
    int.widen(b[y * stride + x])
}

fn resize(mut b: Bytes, p: u64, kind: u64) -> u64 {
    if p >= list.len(b) { return 0 }
    b[p] = 17
    if kind == 0 { list.truncate(mut b, p) }
    if kind == 1 { reset(mut b) }
    if kind == 2 { list.push(mut b, 5) }
    int.widen(b[p])
}

fn cell_at(b: Bytes, base: u64, y: u64, stride: u64, x: u64) -> u64 {
    int.widen(b[base + y * stride + x])
}

fn checked_cell(b: Bytes, base: u64, h: u64, y: u64, stride: u64, x: u64) -> u64 {
    if base + h * stride > list.len(b) { return 0 }
    if x >= stride { return 0 }
    if y >= h { return 0 }
    cell_at(b, base, y, stride, x)
}

fn scan_cells(b: Bytes, base: u64, h: u64, w: u64, stride: u64) -> u64 {
    if w > stride { return 0 }
    if base + h * stride > list.len(b) { return 0 }
    let mut acc = 0u64
    for y in 0u64 .. h {
        for x in 0u64 .. w {
            acc ^= cell_at(b, base, y, stride, x)
        }
    }
    acc
}

fn other_grid(a: Bytes, b: Bytes, h: u64, y: u64, stride: u64, x: u64) -> u64 {
    if h * stride > list.len(a) { return 0 }
    if x >= stride { return 0 }
    if y >= h { return 0 }
    int.widen(b[y * stride + x])
}

fn probe(which: u64, p: u64) -> u64 {
    let b = b"0123456789abcdef0123456789abcdef"
    if which == 0 {
        let mut i = p
        return word(b, mut i)
    }
    if which == 1 { return header(b, b"01") }
    if which == 2 { return guarded(b, p, list.len(b)) }
    if which == 3 { return single(b, p) }
    if which == 4 { return via_private(b, p) }
    if which == 5 { return via_public(b, p) }
    if which == 6 { return int.widen(b[p + 32]) }
    if which == 7 {
        let x: u64 = list.word_be(b, p)
        return x
    }
    if which == 8 { return changed(p) }
    if which == 9 { return cleanup(p) }
    if which == 10 { return list.len(list.slice(b, p, 16)) }
    if which == 11 { return header(b"0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef01234567", b"01") }
    if which == 12 { return guarded(b, p, 64) }
    if which == 13 { return public_read(b, p) }
    if which == 15 { return guarded(b"\0\0\0\0", p, 4) }
    if which == 16 || which == 17 {
        let mut at = 0u64
        return moved_word(b, mut at, p, which == 16)
    }
    if which == 18 { return products(2, 3, p) }
    if which == 19 { return products(3, 3, p) }
    if which == 20 { return products(4, 3, p) }
    if which == 21 { return count(p, 18446744073709551615u64) }
    if which == 22 { return inclusive(p) }
    if which == 23 { return cycle(p) }
    if which == 24 { return write_prefix(p) }
    if which == 25 { return charged(p) }
    if which == 26 {
        let mut xs: Bytes = list.new()
        list.fill(mut xs, 8, 0)
        list.set_word_be(mut xs, p, 42u64)
        return list.word_be(xs, p)
    }
    if which == 27 { return mixed(b, p, true) }
    if which == 28 { return mixed(b, p, false) }
    if which == 29 { return mixed_reset(p) }
    if which == 30 { return mixed_cleanup(b, p) }
    if which == 31 { return ordered(p, 32) }
    if which == 32 { return increment(p, 32) }
    if which == 33 { return paid_read(b, 1, p) }
    if which == 34 { return mixed_direct(b, p) }
    if which == 35 {
        let ran = bound steps p { mixed_direct(b, 1) }
        return match ran { Ok(n) => n, Error(e) => 1000u64 + e.steps }
    }
    if which == 36 { return grid(b, 2, 3, 7, p) }
    if which == 37 {
        let mut data: Bytes = list.new()
        list.fill(mut data, 32, 0)
        return tile(mut data, 2, 3, 7, 10, 2, p)
    }
    if which == 38 { return section(b, 2, 2, 10, p, 10, 30) }
    if which == 39 { return outside(b, 3, 8, p) }
    if which == 40 {
        let mut data: Bytes = list.new()
        list.fill(mut data, 32, 0)
        return resize(mut data, 31, p)
    }
    if which == 41 { return checked_cell(b, 2, 3, 2, 10, p) }
    if which == 42 { return other_grid(b, b"ab", 4, 0, 8, p) }
    if which == 43 { return scan_cells(b, 2, 3, 7, p) }
    if p < 32 { return p + 32 }
    p * 2
}
"#;

// Empty cause chains are successful returns. The same offset can
// overflow a source addition, fail a word's Bounds guard, or end a slice.
pub const CASES: &[(u64, u64, &str)] = &[
    (0, 0, ""),
    (0, 24, ""),
    (0, 25, ""),
    (0, u64::MAX, "Overflow"),
    (1, 0, ""),
    (2, 28, ""),
    (2, 29, ""),
    (2, 33, "Overflow"),
    (3, 0, ""),
    (3, 1, ""),
    (3, u64::MAX - 32, ""),
    (3, u64::MAX - 31, "Overflow"),
    (3, u64::MAX - 15, "Overflow"),
    (4, 0, ""),
    (4, u64::MAX, "Overflow"),
    (5, 0, ""),
    (5, u64::MAX, "Overflow"),
    (6, 0, "Bounds"),
    (6, u64::MAX - 15, "Overflow"),
    (7, 24, ""),
    (7, 25, "Bounds"),
    (7, u64::MAX, "Bounds"),
    (8, 0, "Bounds"),
    (8, 1, ""),
    (9, u64::MAX, "Overflow,Division"),
    (9, 0, "Division"),
    (10, 16, ""),
    (10, 17, "Bounds"),
    (11, 0, ""),
    (12, 31, "Bounds"),
    (13, 32, "Bounds"),
    (14, 31, ""),
    (14, u64::MAX, "Overflow"),
    (15, 0, ""),
    (16, 24, ""),
    (16, 25, "Bounds"),
    (16, u64::MAX, "Bounds"),
    (17, 24, ""),
    (17, 25, "Bounds"),
    (17, u64::MAX, "Bounds"),
    (18, 0, ""),
    (18, u64::MAX / 3, ""),
    (18, u64::MAX / 3 + 1, "Overflow"),
    (19, u64::MAX / 3, ""),
    (20, u64::MAX / 3, "Overflow"),
    (21, 7, ""),
    (21, u64::MAX, ""),
    (21, u64::MAX - 32, ""),
    (21, u64::MAX - 31, "Overflow"),
    (22, u64::MAX, ""),
    (22, u64::MAX - 1, ""),
    (23, 0, ""),
    (23, 8, ""),
    (23, 25, ""),
    (24, 0, ""),
    (24, 2, ""),
    (24, 4, ""),
    (25, 0, ""),
    (25, 3, ""),
    (25, 4, ""),
    (25, 5, ""),
    (26, 0, ""),
    (26, 1, "Bounds"),
    (26, u64::MAX, "Bounds"),
    (27, 31, ""),
    (27, 32, "Bounds"),
    (28, 31, ""),
    (28, 32, "Bounds"),
    (29, 0, "Bounds"),
    (29, 1, ""),
    (30, 0, "Division"),
    (30, 25, "Bounds,Division"),
    (30, u64::MAX, "Overflow,Division"),
    (31, 0, ""),
    (31, 32, ""),
    (31, u64::MAX, ""),
    (32, 31, ""),
    (32, 32, ""),
    (32, u64::MAX, "Overflow"),
    (33, 0, ""),
    (33, 1, ""),
    (33, 2, ""),
    (33, 3, ""),
    (34, 31, ""),
    (34, 32, "Bounds"),
    (34, u64::MAX, "Bounds"),
    (35, 0, ""),
    (35, 1, ""),
    (35, 2, ""),
    (35, 3, ""),
    (35, 4, ""),
    (36, 0, ""),
    (36, 7, ""),
    (36, 10, ""),
    (36, 11, ""),
    (36, u64::MAX / 3, "Overflow"),
    (36, u64::MAX, "Overflow"),
    (37, 5, ""),
    (37, 6, ""),
    (37, u64::MAX, "Overflow"),
    (38, 9, ""),
    (38, 10, ""),
    (39, 7, ""),
    (39, 8, "Bounds"),
    (39, u64::MAX, "Overflow"),
    (40, 0, "Bounds"),
    (40, 1, "Bounds"),
    (40, 2, ""),
    (41, 9, ""),
    (41, 10, ""),
    (42, 1, ""),
    (42, 2, "Bounds"),
    (43, 7, ""),
    (43, 10, ""),
    (43, 11, ""),
];
