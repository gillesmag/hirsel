//! TLS-5 stream redaction shared by the native provider and the evaluator.
//!
//! A redactor replaces every occurrence of a needle with `***`, and occurrences
//! that overlap with one `***`. A needle is one
//! line of a secret under one encoder. The stream is scrubbed behind a fixed
//! hold-back, so what a call releases depends on a secret only once a whole
//! needle has occurred.
use base64ct::{Base64, Encoding as _};
use std::collections::VecDeque;
use zeroize::{Zeroize as _, Zeroizing};

/// The longest piece of a line a needle is built from. A longer line is cut
/// into pieces that overlap by [`OVERLAP`] bytes.
pub const PIECE: usize = 4096;
/// A shorter needle is dropped: it would match ordinary text.
pub const NEEDLE_MIN: usize = 6;
/// Bytes two neighbouring pieces share. The spellings of a whole occurrence's
/// pieces then overlap, so they become one `***`, and a last piece is never
/// shorter than a needle.
const OVERLAP: usize = NEEDLE_MIN;
const STRIDE: usize = PIECE - OVERLAP;
/// The longest needle: the JSON encoder writes a control byte as six bytes, and
/// no encoder writes more for one byte.
pub const WINDOW: usize = 6 * PIECE;
/// Bytes held back. A needle ending at a later byte starts no earlier than
/// `WINDOW - 1` bytes before the last byte read, so every earlier byte is settled.
pub const HOLD: usize = WINDOW - 1;
/// Needle bytes one piece can produce, per byte: raw 1, three Base64
/// alignments 4, JSON 6, URI 3, XML 6, shell 4, quote-trimmed 1.
const EXPANSION: u64 = 25;
/// Bytes one matcher node occupies: a label byte, five `u32` links and its
/// slot in the linking queue.
const NODE: u64 = 1 + 5 * 4 + 4;
/// The matcher's root table and the hold-back, charged once per redactor.
const BASE: u64 = 256 * 4 + WINDOW as u64;

/// The most needle bytes a secret of at most `max` bytes has: its pieces are
/// at most `max` bytes and [`OVERLAP`] more for each piece boundary, and each
/// piece byte spells at most [`EXPANSION`] needle bytes. `max` is the class of
/// the secret's `redact(<max bytes>)`, so the bound tells nothing of the secret.
pub fn needle_bytes(max: u64) -> u64 {
    let boundaries = max / STRIDE as u64;
    EXPANSION.saturating_mul(max.saturating_add(boundaries.saturating_mul(OVERLAP as u64)))
}

/// The charge of one more secret with at most `needles` needle bytes, and of
/// the hold-back for a redactor's `first` secret.
pub fn charge(needles: u64, first: bool) -> u64 {
    needles
        .saturating_mul(NODE)
        .saturating_add(if first { BASE } else { 0 })
}

/// The bytes `chunk` more bytes release after `fed`, when no needle occurs.
/// A call appends at most this many.
pub fn release(fed: u64, chunk: u64) -> u64 {
    let settled = |n: u64| n.saturating_sub(HOLD as u64);
    settled(fed.saturating_add(chunk)) - settled(fed)
}

/// The bytes held after `fed` bytes, which `finish` appends at most.
pub fn held(fed: u64) -> u64 {
    fed.min(HOLD as u64)
}

/// Whether a redactor takes the secret: it has a line of [`NEEDLE_MIN`] bytes.
/// Any other secret would pass unredacted.
pub fn accepts(secret: &[u8]) -> bool {
    lines(secret).next().is_some()
}

fn lines(secret: &[u8]) -> impl Iterator<Item = &[u8]> {
    secret
        .split(|&b| b == b'\n' || b == b'\r')
        .filter(|line| line.len() >= NEEDLE_MIN)
}

/// `line` in pieces of at most [`PIECE`] bytes, each starting [`STRIDE`]
/// bytes after the one before, so neighbours share [`OVERLAP`] bytes.
fn pieces(line: &[u8]) -> impl Iterator<Item = &[u8]> {
    let n = line.len();
    let count = if n <= PIECE {
        1
    } else {
        (n - PIECE).div_ceil(STRIDE) + 1
    };
    (0..count).map(move |i| &line[i * STRIDE..(i * STRIDE + PIECE).min(n)])
}

fn hex(nibble: u8, upper: bool) -> u8 {
    match nibble {
        0..=9 => b'0' + nibble,
        _ if upper => b'A' + nibble - 10,
        _ => b'a' + nibble - 10,
    }
}

fn json(line: &[u8], out: &mut Vec<u8>) {
    for &b in line {
        match b {
            b'"' => out.extend(b"\\\""),
            b'\\' => out.extend(b"\\\\"),
            8 => out.extend(b"\\b"),
            12 => out.extend(b"\\f"),
            b'\t' => out.extend(b"\\t"),
            0..32 => out.extend([
                b'\\',
                b'u',
                b'0',
                b'0',
                hex(b >> 4, false),
                hex(b & 15, false),
            ]),
            _ => out.push(b),
        }
    }
}

fn uri(line: &[u8], out: &mut Vec<u8>) {
    for &b in line {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(b);
        } else {
            out.extend([b'%', hex(b >> 4, true), hex(b & 15, true)]);
        }
    }
}

fn xml(line: &[u8], out: &mut Vec<u8>) {
    for &b in line {
        match b {
            b'&' => out.extend(b"&amp;"),
            b'<' => out.extend(b"&lt;"),
            b'>' => out.extend(b"&gt;"),
            b'"' => out.extend(b"&quot;"),
            b'\'' => out.extend(b"&apos;"),
            _ => out.push(b),
        }
    }
}

fn shell(line: &[u8], out: &mut Vec<u8>) {
    for &b in line {
        if b == b'\'' {
            out.extend(b"'\\''");
        } else {
            out.push(b);
        }
    }
}

/// The Base64 characters that `line` alone decides when it follows `lead`
/// bytes of a three-byte group.
fn base64(line: &[u8], lead: usize, out: &mut Vec<u8>) {
    let mut padded = Zeroizing::new(vec![0; lead]);
    padded.extend_from_slice(line);
    let end = (lead + line.len()) * 8 / 6;
    let whole = padded.len().next_multiple_of(3);
    padded.resize(whole, 0);
    let mut text = Zeroizing::new(vec![0; padded.len() / 3 * 4]);
    Base64::encode(&padded, &mut text).expect("an exact Base64 buffer");
    out.extend_from_slice(&text[(lead * 8).div_ceil(6)..end]);
}

/// One line without a matching pair of surrounding quotes.
fn trimmed(line: &[u8]) -> Option<&[u8]> {
    match line {
        [b'"', inner @ .., b'"'] | [b'\'', inner @ .., b'\''] => Some(inner),
        _ => None,
    }
}

/// An Aho-Corasick automaton in flat arrays that are zeroed on drop. Node 0 is
/// the root.
struct Matcher {
    root: Zeroizing<Vec<u32>>,
    label: Zeroizing<Vec<u8>>,
    child: Zeroizing<Vec<u32>>,
    sibling: Zeroizing<Vec<u32>>,
    fail: Zeroizing<Vec<u32>>,
    /// The needle ending at this node, or 0.
    own: Zeroizing<Vec<u32>>,
    /// The longest needle ending at this node or at a suffix of it, or 0.
    longest: Zeroizing<Vec<u32>>,
    linked: bool,
}

impl Matcher {
    fn new() -> Self {
        Self {
            root: Zeroizing::new(vec![0; 256]),
            label: Zeroizing::new(vec![0]),
            child: Zeroizing::new(vec![0]),
            sibling: Zeroizing::new(vec![0]),
            fail: Zeroizing::new(vec![0]),
            own: Zeroizing::new(vec![0]),
            longest: Zeroizing::new(vec![0]),
            linked: true,
        }
    }

    /// Make room for `nodes` more nodes, so no later push reallocates and
    /// leaves an unzeroed copy behind.
    fn reserve(&mut self, nodes: u64) -> Result<(), HostMemory> {
        fn grow<T: zeroize::Zeroize + Copy>(
            v: &mut Zeroizing<Vec<T>>,
            more: usize,
        ) -> Result<(), HostMemory> {
            if v.capacity() - v.len() < more {
                let mut bigger = Vec::new();
                let room = v.len().checked_add(more).ok_or(HostMemory)?;
                bigger.try_reserve_exact(room).map_err(|_| HostMemory)?;
                bigger.extend_from_slice(&v[..]);
                *v = Zeroizing::new(bigger);
            }
            Ok(())
        }
        let nodes = usize::try_from(nodes).map_err(|_| HostMemory)?;
        grow(&mut self.label, nodes)?;
        grow(&mut self.child, nodes)?;
        grow(&mut self.sibling, nodes)?;
        grow(&mut self.fail, nodes)?;
        grow(&mut self.own, nodes)?;
        grow(&mut self.longest, nodes)
    }

    fn next(&self, node: u32, b: u8) -> u32 {
        if node == 0 {
            return self.root[b as usize];
        }
        let mut at = self.child[node as usize];
        while at != 0 && self.label[at as usize] != b {
            at = self.sibling[at as usize];
        }
        at
    }

    fn add(&mut self, needle: &[u8]) {
        if needle.len() < NEEDLE_MIN {
            return;
        }
        self.linked = false;
        let mut node = 0;
        for &b in needle {
            let mut next = self.next(node, b);
            if next == 0 {
                next = self.label.len() as u32;
                self.label.push(b);
                self.child.push(0);
                self.fail.push(0);
                self.own.push(0);
                self.longest.push(0);
                if node == 0 {
                    self.sibling.push(0);
                    self.root[b as usize] = next;
                } else {
                    self.sibling.push(self.child[node as usize]);
                    self.child[node as usize] = next;
                }
            }
            node = next;
        }
        self.own[node as usize] = needle.len() as u32;
    }

    /// Set the failure links breadth first, so a node's link is final before
    /// its children read it.
    fn link(&mut self) {
        self.linked = true;
        for &node in self.root.iter() {
            self.fail[node as usize] = 0;
            self.longest[node as usize] = self.own[node as usize];
        }
        let mut queue = Zeroizing::new(Vec::with_capacity(self.label.len()));
        queue.extend(self.root.iter().copied().filter(|&node| node != 0));
        let mut head = 0;
        while head < queue.len() {
            let node: u32 = queue[head];
            head += 1;
            let mut at = self.child[node as usize];
            while at != 0 {
                let b = self.label[at as usize];
                let mut link = self.fail[node as usize];
                let target = loop {
                    let next = self.next(link, b);
                    if next != 0 || link == 0 {
                        break next;
                    }
                    link = self.fail[link as usize];
                };
                self.fail[at as usize] = target;
                self.longest[at as usize] =
                    self.own[at as usize].max(self.longest[target as usize]);
                queue.push(at);
                at = self.sibling[at as usize];
            }
        }
    }

    fn step(&self, mut node: u32, b: u8) -> u32 {
        loop {
            let next = self.next(node, b);
            if next != 0 || node == 0 {
                return next;
            }
            node = self.fail[node as usize];
        }
    }
}

/// The host has no memory for a matcher its limit admitted.
#[derive(Debug)]
pub struct HostMemory;

pub struct Redactor {
    matcher: Matcher,
    /// The held bytes, a ring of [`HOLD`] bytes starting at `head`.
    ring: Zeroizing<Vec<u8>>,
    head: usize,
    len: usize,
    node: u32,
    /// Bytes read since the last finish.
    total: u64,
    /// Held positions inside a needle, as disjoint ranges in order. Two that
    /// touch are two occurrences.
    covered: VecDeque<(u64, u64)>,
    /// Stars written for the covered run being released, at most three.
    run: u8,
}

impl Default for Redactor {
    fn default() -> Self {
        Self {
            matcher: Matcher::new(),
            ring: Zeroizing::new(vec![0; HOLD]),
            head: 0,
            len: 0,
            node: 0,
            total: 0,
            covered: VecDeque::new(),
            run: 0,
        }
    }
}

impl Redactor {
    /// Add the needles of a secret that [`accepts`] takes: each piece of each
    /// line raw, without one pair of surrounding quotes, and under each encoder.
    /// `max` is the secret's class, which bounds its length; the matcher
    /// reserves for the class, as the charge does.
    pub fn add(&mut self, secret: &[u8], max: u64) -> Result<(), HostMemory> {
        let matcher = &mut self.matcher;
        matcher.reserve(needle_bytes(max))?;
        let mut needle = Zeroizing::new(Vec::with_capacity(WINDOW));
        for line in lines(secret) {
            if let Some(inner) = trimmed(line) {
                pieces(inner).for_each(|piece| matcher.add(piece));
            }
            for piece in pieces(line) {
                matcher.add(piece);
                let mut encoded = |encode: &dyn Fn(&[u8], &mut Vec<u8>)| {
                    needle.zeroize();
                    encode(piece, &mut needle);
                    matcher.add(&needle);
                };
                encoded(&json);
                encoded(&uri);
                encoded(&xml);
                encoded(&shell);
                for lead in 0..3 {
                    encoded(&|piece, out| base64(piece, lead, out));
                }
            }
        }
        Ok(())
    }

    /// Release the held byte at `position` into `out[*at..]`: one `*` for each
    /// of the first three bytes of a covered run, nothing for its rest.
    fn settle(&mut self, position: u64, b: u8, out: &mut [u8], at: &mut usize) {
        while self
            .covered
            .front()
            .is_some_and(|&(_, end)| end <= position)
        {
            self.covered.pop_front();
            self.run = 0;
        }
        let hidden = self
            .covered
            .front()
            .is_some_and(|&(start, _)| start <= position);
        let b = if !hidden {
            self.run = 0;
            b
        } else if self.run < 3 {
            self.run += 1;
            b'*'
        } else {
            return;
        };
        out[*at] = b;
        *at += 1;
    }

    fn pop(&mut self) -> u8 {
        let b = self.ring[self.head];
        self.head = (self.head + 1) % HOLD;
        self.len -= 1;
        b
    }

    /// Read `chunk` and write the bytes it settles to the front of `out`, which
    /// holds at least [`release`] bytes. Returns the count written.
    pub fn feed(&mut self, chunk: &[u8], out: &mut [u8]) -> usize {
        if !self.matcher.linked {
            self.matcher.link();
        }
        let mut at = 0;
        for &b in chunk {
            self.node = self.matcher.step(self.node, b);
            self.total += 1;
            let longest = u64::from(self.matcher.longest[self.node as usize]);
            if longest != 0 {
                // Needles end in reading order, so this one ends last and can
                // only reach back over earlier ranges.
                let mut start = self.total - longest;
                while let Some(&(earlier, end)) = self.covered.back() {
                    if end <= start {
                        break;
                    }
                    start = start.min(earlier);
                    self.covered.pop_back();
                }
                self.covered.push_back((start, self.total));
            }
            if self.len == HOLD {
                let position = self.total - 1 - HOLD as u64;
                let settled = self.pop();
                self.settle(position, settled, out, &mut at);
            }
            let tail = (self.head + self.len) % HOLD;
            self.ring[tail] = b;
            self.len += 1;
        }
        at
    }

    /// Write every held byte to the front of `out`, which holds at least
    /// [`held`] bytes, and start a new stream. Returns the count written.
    pub fn finish(&mut self, out: &mut [u8]) -> usize {
        let mut at = 0;
        while self.len != 0 {
            let position = self.total - self.len as u64;
            let settled = self.pop();
            self.settle(position, settled, out, &mut at);
        }
        self.ring.zeroize();
        self.ring.resize(HOLD, 0);
        self.head = 0;
        self.node = 0;
        self.total = 0;
        self.covered.clear();
        self.run = 0;
        at
    }
}
