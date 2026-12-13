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
];
