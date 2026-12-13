//! Exact membership for publication inventories. Each root kind derives its edges
//! using its own canonical decoder and binding rules.

use std::io::{self, Write};
use std::io::{BufRead, Read};

pub const MAGIC: &[u8; 8] = b"HIRSCLOS";
pub const VERSION: u8 = 1;
pub const LIBRARY: u8 = 6;
pub const LOCK: u8 = 11;

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct Key {
    pub kind: u8,
    pub digest: [u8; 32],
}

impl Key {
    pub fn write(self, mut write: impl FnMut(&[u8])) {
        write(&[self.kind]);
        write(&self.digest);
    }
}

pub(crate) fn write_header(root: Key, count: usize, mut write: impl FnMut(&[u8])) {
    write(MAGIC);
    write(&[VERSION]);
    root.write(&mut write);
    write_number(count, write);
}

pub fn write_bundle_prefix(out: &mut impl Write, root: Key, count: usize) -> io::Result<()> {
    let mut prefix = Vec::with_capacity(52);
    write_header(root, count, |bytes| prefix.extend_from_slice(bytes));
    out.write_all(&prefix)
}

pub fn write_member_prefix(out: &mut impl Write, key: Key, len: usize) -> io::Result<()> {
    let mut prefix = Vec::with_capacity(43);
    key.write(|bytes| prefix.extend_from_slice(bytes));
    write_number(len, |bytes| prefix.extend_from_slice(bytes));
    out.write_all(&prefix)
}

pub(crate) fn write_number(number: usize, write: impl FnMut(&[u8])) {
    write_u64(number as u64, write);
}

pub(crate) fn write_u64(mut number: u64, mut write: impl FnMut(&[u8])) {
    while number >= 128 {
        write(&[(number as u8 & 127) | 128]);
        number >>= 7;
    }
    write(&[number as u8]);
}

pub(crate) fn read_number(
    start: usize,
    max: u64,
    mut byte: impl FnMut() -> Result<u8, String>,
) -> Result<u64, String> {
    let mut value = 0u64;
    for shift in (0..=63).step_by(7) {
        let byte = byte()?;
        if shift == 63 && byte > 1 {
            break;
        }
        value |= u64::from(byte & 127) << shift;
        if byte & 128 == 0 {
            if (shift != 0 && byte == 0) || value > max {
                break;
            }
            return Ok(value);
        }
    }
    Err(format!("bad number at byte {start}"))
}

pub struct BundleReader<R> {
    input: R,
    offset: usize,
    limit: usize,
    last: Option<Key>,
}

impl<R: BufRead> BundleReader<R> {
    pub fn open(input: R, limit: usize) -> Result<Self, String> {
        let mut bundle = Self {
            input,
            offset: 0,
            limit,
            last: None,
        };
        if &bundle.bytes::<8>()? != MAGIC {
            return Err("Unsupported(closure bundle magic)".into());
        }
        if bundle.bytes::<1>()?[0] != VERSION {
            return Err("Unsupported(closure bundle version)".into());
        }
        Ok(bundle)
    }

    fn bytes<const N: usize>(&mut self) -> Result<[u8; N], String> {
        let mut bytes = [0; N];
        self.advance(N)?;
        self.input
            .read_exact(&mut bytes)
            .map_err(|e| e.to_string())?;
        Ok(bytes)
    }

    fn advance(&mut self, bytes: usize) -> Result<(), String> {
        if bytes > self.limit - self.offset {
            return Err(format!("over the limit of {} bytes", self.limit));
        }
        self.offset += bytes;
        Ok(())
    }

    pub fn key(&mut self, allowed: impl FnOnce(u8) -> bool) -> Result<Key, String> {
        let [kind] = self.bytes()?;
        if !allowed(kind) {
            return Err(format!("Unsupported(closure kind {kind})"));
        }
        Ok(Key {
            kind,
            digest: self.bytes()?,
        })
    }

    pub fn number(&mut self) -> Result<usize, String> {
        read_number(self.offset, usize::MAX as u64, || Ok(self.bytes::<1>()?[0]))
            .map(|n| n as usize)
    }

    pub fn entry(
        &mut self,
        allowed: impl FnOnce(u8) -> bool,
    ) -> Result<(Key, usize, std::io::Take<&mut R>), String> {
        let key = self.key(allowed)?;
        if self.last.replace(key).is_some_and(|last| last >= key) {
            return Err("closure keys are out of order or duplicated".into());
        }
        let len = self.number()?;
        self.advance(len)?;
        Ok((key, len, (&mut self.input).take(len as u64)))
    }

    pub fn end(mut self) -> Result<usize, String> {
        if !self.input.fill_buf().map_err(|e| e.to_string())?.is_empty() {
            if self.offset == self.limit {
                return Err(format!("over the limit of {} bytes", self.limit));
            }
            return Err(format!("trailing bytes at {}", self.offset));
        }
        Ok(self.offset)
    }
}

pub struct ExactClosure<K>(std::collections::HashMap<K, bool>);

impl<K: Copy + Ord + std::hash::Hash> ExactClosure<K> {
    pub fn new(keys: impl IntoIterator<Item = K>) -> Self {
        Self(keys.into_iter().map(|key| (key, false)).collect())
    }

    /// Records a required key. None means the input inventory omitted it.
    /// A repeated reference is satisfied by the same row.
    pub fn require(&mut self, key: K) -> Option<bool> {
        Some(!std::mem::replace(self.0.get_mut(&key)?, true))
    }

    pub fn extra(&self) -> Option<K> {
        // Only a refusal needs key order. Report the same first extra
        // regardless of traversal order or the table's hash seed.
        self.0
            .iter()
            .filter_map(|(&key, &reached)| (!reached).then_some(key))
            .min()
    }
}

#[test]
fn exact_closure_keeps_typed_membership_and_first_extra() {
    let body = (0, [3_u8; 32]);
    let annex = (1, body.1);
    let group = (2, [1; 32]);
    let mut closure = ExactClosure::new([group, annex, body, annex]);
    assert_eq!(closure.require((0, group.1)), None);
    assert_eq!(closure.require(body), Some(true));
    assert_eq!(closure.require(body), Some(false));
    assert_eq!(closure.extra(), Some(annex));
    assert_eq!(closure.require(annex), Some(true));
    assert_eq!(closure.extra(), Some(group));
    assert_eq!(closure.require(group), Some(true));
    assert_eq!(closure.extra(), None);
}
