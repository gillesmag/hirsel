//! Exact membership for publication inventories. Each root kind derives its edges
//! using its own canonical decoder and binding rules.

use std::collections::BTreeMap;
use std::io::{self, Write};
use std::io::{BufRead, Read};

pub(crate) const MAGIC: &[u8; 8] = b"HIRSCLOS";
pub(crate) const VERSION: u8 = 1;
pub(crate) const LIBRARY: u8 = 6;

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(crate) struct Key {
    pub kind: u8,
    pub digest: [u8; 32],
}

impl Key {
    pub(crate) fn write(self, mut write: impl FnMut(&[u8])) {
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

pub(crate) fn write_bundle_prefix(out: &mut impl Write, root: Key, count: usize) -> io::Result<()> {
    let mut prefix = Vec::with_capacity(52);
    write_header(root, count, |bytes| prefix.extend_from_slice(bytes));
    out.write_all(&prefix)
}

pub(crate) fn write_member_prefix(out: &mut impl Write, key: Key, len: usize) -> io::Result<()> {
    let mut prefix = Vec::with_capacity(43);
    key.write(|bytes| prefix.extend_from_slice(bytes));
    write_number(len, |bytes| prefix.extend_from_slice(bytes));
    out.write_all(&prefix)
}

pub(crate) fn write_number(mut number: usize, mut write: impl FnMut(&[u8])) {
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

pub(crate) struct BundleReader<R> {
    input: R,
    offset: usize,
    limit: usize,
    last: Option<Key>,
}

impl<R: BufRead> BundleReader<R> {
    pub(crate) fn open(input: R, limit: usize) -> Result<Self, String> {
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

    pub(crate) fn key(&mut self, allowed: impl FnOnce(u8) -> bool) -> Result<Key, String> {
        let [kind] = self.bytes()?;
        if !allowed(kind) {
            return Err(format!("Unsupported(closure kind {kind})"));
        }
        Ok(Key {
            kind,
            digest: self.bytes()?,
        })
    }

    pub(crate) fn number(&mut self) -> Result<usize, String> {
        read_number(self.offset, usize::MAX as u64, || Ok(self.bytes::<1>()?[0]))
            .map(|n| n as usize)
    }

    pub(crate) fn entry(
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

    pub(crate) fn end(mut self) -> Result<usize, String> {
        if !self.input.fill_buf().map_err(|e| e.to_string())?.is_empty() {
            if self.offset == self.limit {
                return Err(format!("over the limit of {} bytes", self.limit));
            }
            return Err(format!("trailing bytes at {}", self.offset));
        }
        Ok(self.offset)
    }
}

pub(crate) struct ExactClosure<K>(BTreeMap<K, bool>);

impl<K: Copy + Ord> ExactClosure<K> {
    pub(crate) fn new(keys: impl IntoIterator<Item = K>) -> Self {
        Self(keys.into_iter().map(|key| (key, false)).collect())
    }

    /// Records a required key. None means the input inventory omitted it.
    /// A repeated reference is satisfied by the same row.
    pub(crate) fn require(&mut self, key: K) -> Option<bool> {
        Some(!std::mem::replace(self.0.get_mut(&key)?, true))
    }

    pub(crate) fn extra(&self) -> Option<K> {
        self.0
            .iter()
            .find_map(|(&key, &reached)| (!reached).then_some(key))
    }
}
