use sha2::{Digest, Sha256};
use std::fs::{self, File};
use std::hash::Hasher;
use std::io::{self, BufWriter, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use twox_hash::XxHash3_64;

#[path = "hpack_key.rs"]
mod key;
pub use key::Key;
#[path = "hpack_signed_file.rs"]
mod signed_file;
pub use signed_file::SignedFile;
#[path = "hpack_auth.rs"]
mod auth;
#[path = "hpack_verified.rs"]
pub mod verified;
use auth::AUTH_ENTRY;
#[path = "hpack_read.rs"]
mod read;
pub use auth::{Cosign, Seal, Verifier};
#[cfg(test)]
use auth::{ML_DSA_87, auth_section, signed_message};
pub use read::Refusal;

const MAGIC: &[u8; 8] = b"HIRSELPK";
const FORMAT: u32 = 2;
const HEAD: usize = 24;
const ROW: usize = 64;
const TAIL: usize = 72;
const END: &[u8; 8] = b"HPACKEND";
const SECTIONS: u32 = 4;
const SIGNED_SECTIONS: u32 = 5;
const TAIL_FIELDS: usize = 24;
const TAIL_CHECK: usize = TAIL_FIELDS + 32;
const FLAG_REVISED: u32 = 1;
const RAW: u8 = 0;
const REVISED: u8 = 1;
pub(crate) const REVISION_BYTES: usize = 8;
const MAC_AUTH: usize = 8 + AUTH_ENTRY + 32;
const ALIGN: u64 = 8;

pub const LOCAL: [u8; 32] = [0; 32];

pub fn xxh3(bytes: &[u8]) -> u64 {
    XxHash3_64::oneshot(bytes)
}

struct Map {
    at: *const u8,
    len: usize,
    payload_window: Mutex<std::ops::Range<usize>>,
}

// SAFETY: the mapping is read-only and lives until the last `Arc` drops.
unsafe impl Send for Map {}
unsafe impl Sync for Map {}

impl Map {
    fn of(file: &File, len: usize) -> io::Result<Self> {
        // SAFETY: a fresh read-only private mapping of `len > 0` bytes of an
        // open file; packs are never written in place.
        let at = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                len,
                libc::PROT_READ,
                libc::MAP_PRIVATE,
                file.as_raw_fd(),
                0,
            )
        };
        if at == libc::MAP_FAILED {
            return Err(io::Error::last_os_error());
        }
        Ok(Self {
            at: at.cast(),
            len,
            payload_window: Mutex::new(0..0),
        })
    }

    /// Discarded pages fault back from the same immutable inode, even after unlink.
    fn payload(&self, start: usize, end: usize) -> &[u8] {
        let bytes = &self.bytes()[start..end];
        const WINDOW: usize = 2 << 20;
        if self.len > WINDOW {
            let mut recent = self.payload_window.lock().unwrap();
            if start < recent.start || end > recent.end {
                let next = start / WINDOW * WINDOW..end.next_multiple_of(WINDOW).min(self.len);
                let old = std::mem::replace(&mut *recent, next.clone());
                self.discard(old.start, old.end.min(next.start));
                self.discard(old.start.max(next.end), old.end);
            }
        }
        bytes
    }

    fn discard(&self, start: usize, end: usize) {
        if start < end {
            // SAFETY: this page-aligned subrange of the read-only mapping is
            // live. The advice changes only residency, including for slices held
            // by other readers. The filesystem page cache still serves rereads.
            unsafe {
                libc::madvise(
                    self.at.add(start).cast_mut().cast(),
                    end - start,
                    libc::MADV_DONTNEED,
                )
            };
        }
    }

    fn bytes(&self) -> &[u8] {
        // SAFETY: `at..at + len` is the live mapping.
        unsafe { std::slice::from_raw_parts(self.at, self.len) }
    }
}

impl Drop for Map {
    fn drop(&mut self) {
        // SAFETY: the mapping `of` made, unmapped once.
        unsafe { libc::munmap(self.at.cast_mut().cast(), self.len) };
    }
}

enum Held {
    Mapped(Map),
    Owned(Vec<u8>),
}

impl Held {
    fn bytes(&self) -> &[u8] {
        match self {
            Self::Mapped(map) => map.bytes(),
            Self::Owned(bytes) => bytes,
        }
    }
}

#[derive(Clone)]
pub struct Bytes {
    map: Arc<Held>,
    start: usize,
    len: usize,
}
impl Bytes {
    pub fn map_file(file: &File, len: usize) -> io::Result<Self> {
        let map = Arc::new(Held::Mapped(Map::of(file, len)?));
        Ok(Self { map, start: 0, len })
    }
}

impl Bytes {
    pub fn len(&self) -> usize {
        self.len
    }
}

impl AsRef<[u8]> for Bytes {
    fn as_ref(&self) -> &[u8] {
        let end = self.start + self.len;
        match self.map.as_ref() {
            Held::Mapped(map) => map.payload(self.start, end),
            Held::Owned(bytes) => &bytes[self.start..end],
        }
    }
}

#[derive(Clone, Copy)]
pub struct Row {
    pub kind: u8,
    encoding: u8,
    origin: u16,
    pub name: [u8; 32],
    pub offset: u64,
    pub stored: u32,
    raw: u32,
    pub check: u64,
}

impl Row {
    fn decode(row: &[u8]) -> Self {
        let word = |at: usize| u64::from_le_bytes(row[at..at + 8].try_into().unwrap());
        let half = |at: usize| u32::from_le_bytes(row[at..at + 4].try_into().unwrap());
        Self {
            kind: row[0],
            encoding: row[1],
            origin: u16::from_le_bytes([row[2], row[3]]),
            name: row[8..40].try_into().unwrap(),
            offset: word(40),
            stored: half(48),
            raw: half(52),
            check: word(56),
        }
    }

    fn encode(&self, out: &mut Vec<u8>) {
        out.push(self.kind);
        out.push(self.encoding);
        out.extend_from_slice(&self.origin.to_le_bytes());
        out.extend_from_slice(&[0; 4]);
        out.extend_from_slice(&self.name);
        out.extend_from_slice(&self.offset.to_le_bytes());
        out.extend_from_slice(&self.stored.to_le_bytes());
        out.extend_from_slice(&self.raw.to_le_bytes());
        out.extend_from_slice(&self.check.to_le_bytes());
    }
}

fn fano_bits(rows: usize) -> u32 {
    rows.checked_ilog2()
        .map_or(0, |log| log.saturating_sub(2).min(16))
}

fn padded(payload: usize) -> u64 {
    (payload as u64).next_multiple_of(ALIGN)
}

fn base_bytes(rows: usize) -> u64 {
    (HEAD + TAIL + MAC_AUTH + LOCAL.len()) as u64 + (4u64 << fano_bits(rows))
}

fn serialized_bytes(payload: u64, rows: usize, foreign: usize) -> u64 {
    base_bytes(rows) + payload + rows as u64 * ROW as u64 + foreign as u64 * LOCAL.len() as u64
}

#[derive(Clone, Default)]
pub(crate) struct Size {
    payload: u64,
    rows: usize,
    foreign: rustc_hash::FxHashSet<[u8; 32]>,
}

impl Size {
    pub(crate) fn single(payload: usize, origin: &[u8; 32]) -> u64 {
        serialized_bytes(padded(payload), 1, usize::from(*origin != LOCAL))
    }

    pub(crate) fn try_add(
        &mut self,
        len: usize,
        origin: [u8; 32],
        replaced: Option<usize>,
        limit: u64,
    ) -> bool {
        let payload = self.payload - replaced.map_or(0, padded) + padded(len);
        let rows = self.rows + usize::from(replaced.is_none());
        let new_origin = origin != LOCAL && !self.foreign.contains(&origin);
        let foreign = self.foreign.len() + usize::from(new_origin);
        if foreign > u16::MAX as usize || serialized_bytes(payload, rows, foreign) > limit {
            return false;
        }
        self.payload = payload;
        self.rows = rows;
        if new_origin {
            self.foreign.insert(origin);
        }
        true
    }
}

pub(crate) fn merge_size_bound(lengths: impl Iterator<Item = u64>) -> u64 {
    let data = lengths
        .map(|len| len.saturating_sub(base_bytes(0)))
        .fold(0, u64::saturating_add);
    let rows = usize::try_from(data / ROW as u64).unwrap_or(usize::MAX);
    data.saturating_add(base_bytes(rows))
}

fn bucket(name: &[u8; 32], bits: u32) -> usize {
    if bits == 0 {
        0
    } else {
        (u32::from_be_bytes(name[..4].try_into().unwrap()) >> (32 - bits)) as usize
    }
}

pub struct Pack {
    map: Arc<Held>,
    base: usize,
    rows_at: usize,
    rows: usize,
    bits: u32,
    origins: Vec<[u8; 32]>,
    hashes_at: Option<usize>,
    has_revised: bool,
    checked: Arc<[AtomicBool]>,
}

pub fn valid_index_range(start: u64, len: u64) -> bool {
    start >= HEAD as u64
        && len
            .checked_sub(start)
            .is_some_and(|size| size >= TAIL as u64)
}

impl Pack {
    pub(crate) fn release_resident(&self) {
        if let Held::Mapped(map) = self.map.as_ref() {
            *map.payload_window.lock().unwrap() = 0..0;
            map.discard(0, map.len);
        }
    }

    pub(crate) fn read_elsewhere(&self) -> bool {
        Arc::strong_count(&self.map) > 1
    }

    pub fn well_formed(&self) -> bool {
        if self.origins.first() != Some(&LOCAL)
            || self.origins.windows(2).any(|pair| pair[0] >= pair[1])
        {
            return false;
        }
        let mut ends = vec![0u32; 1 << self.bits];
        let mut previous: Option<([u8; 32], u8, u16)> = None;
        for at in 0..self.rows {
            let row = self.row(at);
            let order = (row.name, row.kind, row.origin);
            let valid_encoding = match row.encoding {
                RAW => row.raw == row.stored,
                REVISED => {
                    self.hashes_at.is_none()
                        && self.has_revised
                        && u64::from(row.raw).checked_add(REVISION_BYTES as u64)
                            == Some(u64::from(row.stored))
                }
                _ => false,
            };
            if previous.is_some_and(|previous| previous >= order)
                || usize::from(row.origin) >= self.origins.len()
                || !valid_encoding
                || row.offset % ALIGN != 0
                || row.offset < HEAD as u64
                || row
                    .offset
                    .checked_add(u64::from(row.stored))
                    .is_none_or(|end| end > self.rows_at as u64)
            {
                return false;
            }
            previous = Some(order);
            ends[bucket(&row.name, self.bits)] += 1;
        }
        let mut end = 0;
        (0..ends.len()).all(|bucket| {
            end += ends[bucket];
            self.fano(bucket) as u32 == end
        })
    }

    fn fano(&self, bucket: usize) -> usize {
        let at = self.rows_at + self.rows * ROW + 4 * bucket - self.base;
        u32::from_le_bytes(self.map.bytes()[at..at + 4].try_into().unwrap()) as usize
    }

    pub fn hash(&self, at: usize) -> Option<[u8; 32]> {
        let start = self.hashes_at? + 32 * at - self.base;
        Some(self.map.bytes()[start..start + 32].try_into().unwrap())
    }

    pub fn row(&self, at: usize) -> Row {
        let start = self.rows_at + at * ROW - self.base;
        Row::decode(&self.map.bytes()[start..start + ROW])
    }

    pub fn rows(&self) -> usize {
        self.rows
    }

    pub fn origin(&self, at: usize) -> [u8; 32] {
        self.origins[usize::from(self.row(at).origin)]
    }

    pub fn find(
        &self,
        kind: u8,
        name: &[u8; 32],
        admit: impl Fn(&[u8; 32]) -> bool,
    ) -> Option<usize> {
        let bucket = bucket(name, self.bits);
        let (mut low, high) = (
            if bucket == 0 {
                0
            } else {
                self.fano(bucket - 1)
            },
            self.fano(bucket),
        );
        let mut high_search = high;
        while low < high_search {
            let mid = low + (high_search - low) / 2;
            if (self.row(mid).name, self.row(mid).kind) < (*name, kind) {
                low = mid + 1;
            } else {
                high_search = mid;
            }
        }
        (low..high)
            .take_while(|&at| {
                let row = self.row(at);
                row.name == *name && row.kind == kind
            })
            .find(|&at| admit(&self.origin(at)))
    }

    #[cfg(any(test, feature = "native-test-fixtures"))]
    pub fn raw_revised(&self, at: usize) -> (Option<u64>, Vec<u8>) {
        let row = self.row(at);
        let start = row.offset as usize;
        let stored = &self.map.bytes()[start..start + row.stored as usize];
        if row.encoding == REVISED && stored.len() >= REVISION_BYTES {
            let rev = u64::from_le_bytes(stored[..REVISION_BYTES].try_into().unwrap());
            (Some(rev), stored[REVISION_BYTES..].to_vec())
        } else {
            (None, stored.to_vec())
        }
    }

    pub(crate) fn has_revised(&self) -> bool {
        self.has_revised
    }

    pub(crate) fn revised_rows(&self) -> impl Iterator<Item = (usize, Row, [u8; 32])> + '_ {
        (0..self.rows).filter_map(|at| {
            let row = self.row(at);
            (row.encoding == REVISED).then(|| (at, row, self.origins[usize::from(row.origin)]))
        })
    }

    pub(crate) fn max_revision(&self) -> u64 {
        if !self.has_revised {
            return 0;
        }
        let mut best = 0u64;
        for at in 0..self.rows {
            if self.row(at).encoding == REVISED
                && let Some((Some(rev), _)) = self.entry_revised(at)
            {
                best = best.max(rev);
            }
        }
        best
    }

    pub fn entry(&self, at: usize) -> Option<Bytes> {
        self.entry_revised(at).map(|(_, bytes)| bytes)
    }

    pub(crate) fn entry_revised(&self, at: usize) -> Option<(Option<u64>, Bytes)> {
        let row = self.row(at);
        if self.base > 0 {
            return None;
        }
        let stored = Bytes {
            map: self.map.clone(),
            start: row.offset as usize,
            len: row.stored as usize,
        };
        if !self.checked[at].load(Ordering::Relaxed) {
            if !self.checks(at, stored.as_ref()) {
                return None;
            }
            self.checked[at].store(true, Ordering::Relaxed);
        }
        match row.encoding {
            RAW => Some((None, stored)),
            REVISED => {
                if !self.has_revised
                    || self.hashes_at.is_some()
                    || row.stored as usize != row.raw as usize + REVISION_BYTES
                {
                    return None;
                }
                let rev = u64::from_le_bytes(stored.as_ref()[..REVISION_BYTES].try_into().unwrap());
                Some((
                    Some(rev),
                    Bytes {
                        map: self.map.clone(),
                        start: row.offset as usize + REVISION_BYTES,
                        len: row.raw as usize,
                    },
                ))
            }
            _ => None,
        }
    }

    pub fn checks(&self, at: usize, bytes: &[u8]) -> bool {
        match self.hash(at) {
            Some(hash) => {
                bytes.len() == self.row(at).stored as usize
                    && <[u8; 32]>::from(Sha256::digest(bytes)) == hash
            }
            None => xxh3(bytes) == self.row(at).check,
        }
    }
}

fn head(sections: u32, flags: u32) -> Vec<u8> {
    let mut head = Vec::with_capacity(HEAD);
    head.extend_from_slice(MAGIC);
    head.extend_from_slice(&FORMAT.to_le_bytes());
    head.extend_from_slice(&flags.to_le_bytes());
    head.extend_from_slice(&sections.to_le_bytes());
    head.extend_from_slice(&[0; 4]);
    head
}

pub fn index_start(bytes: &[u8]) -> Option<u64> {
    let tail = bytes.get(bytes.len().checked_sub(TAIL)?..)?;
    Some(u64::from_le_bytes(tail[..8].try_into().unwrap()))
}

fn root(head: &[u8], index: &[u8], fields: &[u8]) -> [u8; 32] {
    let mut root = Sha256::new();
    root.update(head);
    root.update(index);
    root.update(fields);
    root.finalize().into()
}

pub struct Put<B> {
    pub kind: u8,
    pub name: [u8; 32],
    pub origin: [u8; 32],
    pub revision: Option<u64>,
    pub bytes: B,
}

/// Sorts entries; duplicate `(name, kind, origin)` keeps the highest revision (ties keep first).
pub fn write<B: AsRef<[u8]>>(file: &mut File, key: &Key, entries: Vec<Put<B>>) -> io::Result<u64> {
    write_sealed(file, Seal::Mac(key), entries)
}

pub(crate) fn write_observed<B: AsRef<[u8]>>(
    file: &mut File,
    key: &Key,
    entries: Vec<Put<B>>,
    observe: impl FnMut(&B),
) -> io::Result<u64> {
    write_sealed_observed(file, Seal::Mac(key), entries, observe)
}

pub fn write_sealed<B: AsRef<[u8]>>(
    out: &mut impl Write,
    seal: Seal<'_>,
    entries: Vec<Put<B>>,
) -> io::Result<u64> {
    write_sealed_observed(out, seal, entries, |_| {})
}

fn write_sealed_observed<B: AsRef<[u8]>>(
    out: &mut impl Write,
    seal: Seal<'_>,
    mut entries: Vec<Put<B>>,
    mut observe: impl FnMut(&B),
) -> io::Result<u64> {
    let signed = matches!(seal, Seal::Signed(_));
    if signed && entries.iter().any(|entry| entry.revision.is_some()) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "signed packs cannot carry local write revisions",
        ));
    }
    let mut origins: Vec<_> = entries.iter().map(|entry| entry.origin).collect();
    origins.push(LOCAL);
    origins.sort_unstable();
    origins.dedup();
    if origins.len() > u16::MAX as usize + 1 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "too many pack origins",
        ));
    }
    let origin_of = |id: &[u8; 32]| origins.binary_search(id).unwrap() as u16;
    entries.sort_by(|a, b| {
        (a.name, a.kind, a.origin)
            .cmp(&(b.name, b.kind, b.origin))
            .then_with(|| b.revision.cmp(&a.revision))
    });
    entries.dedup_by_key(|entry| (entry.name, entry.kind, entry.origin));
    let flags = if entries.iter().any(|entry| entry.revision.is_some()) {
        FLAG_REVISED
    } else {
        0
    };
    let head = head(if signed { SIGNED_SECTIONS } else { SECTIONS }, flags);
    let mut hashes = Vec::with_capacity(if signed { entries.len() * 32 } else { 0 });
    let mut out = BufWriter::new(out);
    out.write_all(&head)?;
    let mut offset = HEAD as u64;
    let mut index = Vec::with_capacity(entries.len() * ROW);
    let bits = fano_bits(entries.len());
    let mut fano = vec![0u32; 1 << bits];
    for entry in &entries {
        let bytes = entry.bytes.as_ref();
        let raw = u32::try_from(bytes.len()).map_err(|_| {
            io::Error::new(io::ErrorKind::InvalidInput, "a pack entry is at most 4 GiB")
        })?;
        let (encoding, stored, check) = match entry.revision {
            Some(rev) => {
                let stored = raw.checked_add(REVISION_BYTES as u32).ok_or_else(|| {
                    io::Error::new(io::ErrorKind::InvalidInput, "a pack entry is at most 4 GiB")
                })?;
                let rev_bytes = rev.to_le_bytes();
                let mut hasher = XxHash3_64::default();
                hasher.write(&rev_bytes);
                hasher.write(bytes);
                (REVISED, stored, hasher.finish())
            }
            None => (RAW, raw, xxh3(bytes)),
        };
        Row {
            kind: entry.kind,
            encoding,
            origin: origin_of(&entry.origin),
            name: entry.name,
            offset,
            stored,
            raw,
            check,
        }
        .encode(&mut index);
        fano[bucket(&entry.name, bits)] += 1;
        if signed {
            hashes.extend_from_slice(&Sha256::digest(bytes));
        }
        if let Some(rev) = entry.revision {
            out.write_all(&rev.to_le_bytes())?;
        }
        out.write_all(bytes)?;
        observe(&entry.bytes);
        let padding = padded(stored as usize) - u64::from(stored);
        out.write_all(&[0; ALIGN as usize][..padding as usize])?;
        offset += u64::from(stored) + padding;
    }
    let mut end = 0;
    for count in fano {
        end += count;
        index.extend_from_slice(&end.to_le_bytes());
    }
    for origin in &origins {
        index.extend_from_slice(origin);
    }
    index.extend_from_slice(&hashes);
    let mut tail = Vec::with_capacity(TAIL);
    tail.extend_from_slice(&offset.to_le_bytes());
    tail.extend_from_slice(&(entries.len() as u32).to_le_bytes());
    tail.extend_from_slice(&(origins.len() as u32).to_le_bytes());
    tail.extend_from_slice(&bits.to_le_bytes());
    tail.extend_from_slice(&[0; 4]);
    let auth = seal_tail(&head, &index, &mut tail, |root| seal.auth(root))?;
    out.write_all(&index)?;
    out.write_all(&auth)?;
    out.write_all(&tail)?;
    out.flush()?;
    Ok(offset + (index.len() + auth.len() + TAIL) as u64)
}

fn seal_tail(
    head: &[u8],
    index: &[u8],
    tail: &mut Vec<u8>,
    auth: impl FnOnce(&[u8; 32]) -> io::Result<Vec<u8>>,
) -> io::Result<Vec<u8>> {
    tail.truncate(TAIL_FIELDS);
    let root = root(head, index, tail);
    let auth = auth(&root)?;
    tail.extend_from_slice(&root);
    let mut check = XxHash3_64::default();
    check.write(head);
    check.write(index);
    check.write(&auth);
    check.write(tail);
    tail.extend_from_slice(&check.finish().to_le_bytes());
    tail.extend_from_slice(END);
    Ok(auth)
}

pub fn open(path: &Path) -> io::Result<File> {
    fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)
}

#[cfg(any(test, feature = "test-internals"))]
#[path = "hpack_tests.rs"]
pub mod tests;
