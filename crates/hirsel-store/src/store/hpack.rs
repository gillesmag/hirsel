//! `.hpack`: the one pack format of the local store and the depot.
//!
//! A pack is `HEAD payload* ROWS FANO ORIG [HASH] AUTH TAIL`:
//!
//! - `HEAD` (24 bytes): `MAGIC`, the format `FORMAT` (u32), flags (u32,
//!   bit 0 = `FLAG_REVISED` in local packs that carry revised mutable
//!   entries, zero in immutable and signed packs), the number of index
//!   sections (u32) and four zero bytes.
//! - each payload: one entry's stored bytes, starting 8-aligned. Encoding 0
//!   (`RAW`) stores the raw bytes; encoding 1 (`REVISED`, local packs only)
//!   prefixes an 8-byte little-endian local logical write revision before
//!   the raw bytes.
//! - `ROWS`: one `ROW`-byte row per entry: kind (u8), encoding (u8), origin
//!   (u16, an index into `ORIG`), four zero bytes, the entry's 32-byte name,
//!   its payload's offset (u64), stored and raw lengths (u32 each) and the
//!   xxh3-64 of its stored bytes. Rows are sorted by name, then kind, then
//!   origin, and each such triple appears once.
//! - `FANO`: `2^k` u32 bucket ends over the top `k` bits of the name, with
//!   `k = clamp(floor(log2 n) - 2, 0, 16)` for `n` rows, so a lookup reads
//!   one bucket of about four rows.
//! - `ORIG`: strictly increasing 32-byte origin ids, starting with `LOCAL`.
//! - `AUTH`: the authenticators, each vouching for the index root: a count
//!   (u32, at least one) and four zero bytes, then each entry, strictly
//!   sorted by algorithm then key id: the algorithm (u8) and seven zero
//!   bytes, the 32-byte key id, the authenticator's length (u32) and four
//!   zero bytes, the authenticator, and zero bytes to the next multiple of 8.
//! - `TAIL` (`TAIL` bytes): the rows' offset (u64), the row and origin
//!   counts (u32 each), `k` (u32) and four zero bytes; the index root; the
//!   xxh3-64 of `HEAD` and every byte from `ROWS` to here; `END`.
//!
//! The index root is the SHA-256 of `HEAD`, the index sections before
//! `AUTH` and the tail's first 24 bytes, so it covers every row and through
//! each row's xxh3 its payload. `AUTH` vouches for the root, and every entry
//! in it must: a reader refuses a pack with an algorithm or key it does not
//! take, and a pack whose authenticators are not exactly the keys it
//! requires. A local pack carries one: `Mac`, the HMAC-SHA256 of the root
//! under this store's key (`Key`), which no copy of the cache carries, under
//! key id `LOCAL`. The xxh3 check guards the index against damage; a row's
//! own check guards its payload and runs on the row's first use.
//!
//! A depot pack (`store::remote`) is the signed form: a fourth index
//! section, `HASH`, holds the SHA-256 of each row's stored bytes, and each
//! authenticator is a signature over `"hirsel.pack.v2\0" ‖ root` by the key
//! its id names: `ED25519`, or `ML_DSA_87`, whose tag is reserved and which
//! every reader refuses until G-23 adds its verifier. Several keys may
//! co-sign. The root covers `HASH`, so the signatures vouch for every
//! payload by a collision-resistant hash; an entry of a signed pack is
//! checked against its SHA-256 on first use, and its index, written by
//! another host, is checked whole before any row is used. Its `HEAD` is
//! fixed, so a signed pack's index (the bytes from `ROWS` to the end) is
//! verified without its payloads (`Pack::signed_index`).
//!
//! A pack is read through a read-only private mapping, so an entry is a
//! slice of the mapping with no copy. Packs are written whole under a
//! temporary name and renamed in, never written in place, so a mapped pack
//! never changes under its reader.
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
use auth::{AUTH_ENTRY, MAC, authenticators};
pub use auth::{Cosign, Seal, Verifier};
#[cfg(test)]
use auth::{ML_DSA_87, auth_section, signed_message};

const MAGIC: &[u8; 8] = b"HIRSELPK";
const FORMAT: u32 = 2;
const HEAD: usize = 24;
const ROW: usize = 64;
const TAIL: usize = 72;
const END: &[u8; 8] = b"HPACKEND";
/// The index sections: `ROWS`, `FANO`, `ORIG` and `AUTH`.
const SECTIONS: u32 = 4;
/// A signed pack's index sections: `ROWS`, `FANO`, `ORIG`, `HASH` and `AUTH`.
const SIGNED_SECTIONS: u32 = 5;
/// The tail's fields the root covers: offsets and counts.
const TAIL_FIELDS: usize = 24;
/// Where the xxh3 check sits in the tail, after the root.
const TAIL_CHECK: usize = TAIL_FIELDS + 32;
/// Header flag: this local pack contains at least one revised mutable entry.
const FLAG_REVISED: u32 = 1;
/// Encoding 0: the stored bytes are the entry's bytes.
const RAW: u8 = 0;
/// Encoding 1 (local packs only): an 8-byte little-endian logical write
/// revision followed by the entry's raw bytes.
const REVISED: u8 = 1;
/// Byte length of the local logical write revision prefix on a revised entry.
pub(crate) const REVISION_BYTES: usize = 8;
/// A local pack's `AUTH`: its count and one `Mac` entry.
const MAC_AUTH: usize = 8 + AUTH_ENTRY + 32;
const ALIGN: u64 = 8;

/// The origin of every entry this store's own processes wrote.
pub const LOCAL: [u8; 32] = [0; 32];

/// The xxh3-64 every check in a pack uses.
pub fn xxh3(bytes: &[u8]) -> u64 {
    XxHash3_64::oneshot(bytes)
}

/// A read-only private mapping of a whole pack file.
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
        // open file; packs are never written in place (module docs).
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

    /// Keep adjacent payload reads resident together. Index lookups use the tail
    /// directly. A reader can keep an entry through a merge or generation flip:
    /// discarded pages fault back from the same immutable inode, even after unlink.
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

/// The bytes a pack is read from: its whole file mapped, or bytes received
/// from a depot (a whole catalog, or a pack's index alone).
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

/// One entry's bytes: a slice of its pack's mapping.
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

/// One row of a pack's index.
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

/// Exact serialized size of distinct entries, including payload padding.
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

    /// Account for an insertion or a replacement of an existing row only
    /// if the resulting pack fits.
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

/// Upper bound for merging packs by their file lengths. Remove each
/// input's fixed sections and its minimum FANO size. The remaining bytes
/// bound the row count, which bounds the merged FANO size.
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

/// What vouches for a pack: this store's key, or every key a signed pack's
/// reader requires to have signed it.
#[derive(Clone, Copy)]
enum Vouch<'a> {
    Mac(&'a Key),
    Signed(&'a [Verifier<'a>]),
}

/// A pack whose index checked and whose authenticator verified.
pub struct Pack {
    map: Arc<Held>,
    /// Where in the pack the held bytes start: zero for a mapped pack, the
    /// index's offset for a signed index received alone.
    base: usize,
    rows_at: usize,
    rows: usize,
    bits: u32,
    origins: Vec<[u8; 32]>,
    /// Where the `HASH` section starts in the pack, for a signed pack.
    hashes_at: Option<usize>,
    /// Whether this local pack contains any revised mutable entries.
    has_revised: bool,
    /// Rows whose payload check passed in this process, shared by every
    /// open of the same verified file.
    checked: Arc<[AtomicBool]>,
}

/// The listed index must leave room for both the header and the trailing seal.
pub fn valid_index_range(start: u64, len: u64) -> bool {
    start >= HEAD as u64
        && len
            .checked_sub(start)
            .is_some_and(|size| size >= TAIL as u64)
}

impl Pack {
    /// Drop this pack's resident pages; its mapping stays.
    pub(crate) fn release_resident(&self) {
        if let Held::Mapped(map) = self.map.as_ref() {
            *map.payload_window.lock().unwrap() = 0..0;
            map.discard(0, map.len);
        }
    }

    /// Whether a reader still holds bytes of this pack.
    pub(crate) fn read_elsewhere(&self) -> bool {
        Arc::strong_count(&self.map) > 1
    }

    /// The pack in `file`, opened from `path`, or `None` when it is not a
    /// whole pack this store's `key` vouches for. Its index is checked whole
    /// once per process for each version of the file (`verified`).
    pub fn open(file: &File, path: &Path, key: &Key) -> io::Result<Option<Self>> {
        let metadata = file.metadata()?;
        let id = verified::FileId::of(&metadata);
        let index = match verified::reuse(path, id, key) {
            Some(None) => return Ok(None),
            Some(Some(index)) => Some(index),
            None => None,
        };
        let Ok(len) = usize::try_from(metadata.len()) else {
            return Ok(None);
        };
        if len < HEAD + TAIL {
            return Ok(None);
        }
        let map = Arc::new(Held::Mapped(Map::of(file, len)?));
        if let Some(index) = index {
            return Ok(Some(Self::verified(map, index)));
        }
        #[cfg(any(test, feature = "test-internals"))]
        verified::tests::count_check(id);
        let pack = Self::check(map, 0, Vouch::Mac(key));
        let index = pack.as_ref().map(|pack| verified::Index {
            rows_at: pack.rows_at,
            rows: pack.rows,
            bits: pack.bits,
            origins: pack.origins.clone(),
            has_revised: pack.has_revised,
            checked: pack.checked.clone(),
        });
        verified::remember(path, id, key, index);
        Ok(pack)
    }

    fn verified(map: Arc<Held>, index: verified::Index) -> Self {
        Self {
            map,
            base: 0,
            rows_at: index.rows_at,
            rows: index.rows,
            bits: index.bits,
            origins: index.origins,
            hashes_at: None,
            has_revised: index.has_revised,
            checked: index.checked,
        }
    }

    /// The signed pack `bytes`, held whole, when exactly the keys `signers`
    /// signed it.
    pub fn signed(bytes: Vec<u8>, signers: &[Verifier<'_>]) -> Option<Self> {
        if bytes.len() < HEAD + TAIL {
            return None;
        }
        Self::check(Arc::new(Held::Owned(bytes)), 0, Vouch::Signed(signers))
    }

    /// The signed pack of `len` bytes whose index, the bytes from its
    /// `ROWS` to its end, is `index`, when exactly the keys `signers` signed
    /// it: its rows are read here and its payloads fetched by their offsets.
    pub fn signed_index(index: Vec<u8>, len: u64, signers: &[Verifier<'_>]) -> Option<Self> {
        let base = usize::try_from(len).ok()?.checked_sub(index.len())?;
        if !valid_index_range(base as u64, len) {
            return None;
        }
        Self::check(Arc::new(Held::Owned(index)), base, Vouch::Signed(signers))
    }

    fn check(map: Arc<Held>, base: usize, vouch: Vouch<'_>) -> Option<Self> {
        let bytes = map.bytes();
        let len = base + bytes.len();
        let tail_at = len - TAIL;
        let tail = &bytes[tail_at - base..];
        let half = |at: usize| u32::from_le_bytes(tail[at..at + 4].try_into().unwrap()) as usize;
        let sections = match vouch {
            Vouch::Mac(_) => SECTIONS,
            Vouch::Signed(_) => SIGNED_SECTIONS,
        };
        let head = match base {
            0 => bytes[..HEAD].to_vec(),
            _ => head(sections, 0),
        };
        let flags = u32::from_le_bytes(head[12..16].try_into().unwrap());
        let allowed_flags = match vouch {
            Vouch::Mac(_) => FLAG_REVISED,
            Vouch::Signed(_) => 0,
        };
        if flags & !allowed_flags != 0
            || head != self::head(sections, flags)
            || &tail[TAIL - 8..] != END
        {
            return None;
        }
        let mut check = XxHash3_64::default();
        check.write(&head);
        let rows_at = usize::try_from(u64::from_le_bytes(tail[..8].try_into().unwrap())).ok()?;
        if rows_at < HEAD.max(base) || rows_at > tail_at || (base > 0 && rows_at != base) {
            return None;
        }
        check.write(&bytes[rows_at - base..tail_at - base + TAIL_CHECK]);
        if check.finish().to_le_bytes() != tail[TAIL_CHECK..TAIL_CHECK + 8] {
            return None;
        }
        let (rows, origins, bits) = (half(8), half(12), half(16) as u32);
        if bits != fano_bits(rows) || origins == 0 || tail[20..24] != [0; 4] {
            return None;
        }
        let fano_at = rows_at.checked_add(rows.checked_mul(ROW)?)?;
        let orig_at = fano_at.checked_add(4 << bits)?;
        let hashes_at = orig_at.checked_add(origins.checked_mul(32)?)?;
        let index_end = match vouch {
            Vouch::Mac(_) => hashes_at,
            Vouch::Signed(_) => hashes_at.checked_add(rows.checked_mul(32)?)?,
        };
        if index_end > tail_at {
            return None;
        }
        let index = &bytes[rows_at - base..index_end - base];
        let root = root(&head, index, &tail[..TAIL_FIELDS]);
        if root[..] != tail[TAIL_FIELDS..TAIL_CHECK] {
            return None;
        }
        let entries = authenticators(&bytes[index_end - base..tail_at - base])?;
        // Every authenticator must vouch, and they must be exactly the keys
        // the reader requires: one it cannot check refuses the pack.
        let vouched = match vouch {
            Vouch::Mac(key) => {
                matches!(&entries[..], [entry] if entry.algorithm == MAC
                    && entry.key_id == LOCAL
                    && key.verifies(&root, entry.bytes))
            }
            Vouch::Signed(signers) => {
                let mut required = signers.to_vec();
                required.sort_by_key(|signer| (signer.algorithm(), signer.key_id()));
                entries.len() == required.len()
                    && entries.iter().zip(required).all(|(entry, signer)| {
                        entry.algorithm == signer.algorithm()
                            && entry.key_id == signer.key_id()
                            && signer.verifies(&root, entry.bytes)
                    })
            }
        };
        if !vouched {
            return None;
        }
        let origin_ids = bytes[orig_at - base..hashes_at - base]
            .as_chunks::<32>()
            .0
            .to_vec();
        let pack = Self {
            rows_at,
            rows,
            bits,
            checked: (0..rows).map(|_| AtomicBool::new(false)).collect(),
            base,
            map: map.clone(),
            origins: origin_ids,
            hashes_at: matches!(vouch, Vouch::Signed(_)).then_some(hashes_at),
            has_revised: (flags & FLAG_REVISED) != 0,
        };
        // A Mac vouches that this store wrote the index, so its order,
        // fan-out and bounds are the writer's; another host's are checked.
        match vouch {
            Vouch::Mac(_) => Some(pack),
            Vouch::Signed(_) => pack.well_formed().then_some(pack),
        }
    }

    /// Whether an index keeps the format's invariants: rows strictly
    /// sorted, the fan-out their buckets' ends, origin ids strictly increasing
    /// from `LOCAL`, and each payload raw (or local revised), aligned, between
    /// `HEAD` and `ROWS`.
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

    /// The SHA-256 of row `at`'s stored bytes, for a signed pack.
    pub fn hash(&self, at: usize) -> Option<[u8; 32]> {
        let start = self.hashes_at? + 32 * at - self.base;
        Some(self.map.bytes()[start..start + 32].try_into().unwrap())
    }

    /// Row `at` of the index.
    pub fn row(&self, at: usize) -> Row {
        let start = self.rows_at + at * ROW - self.base;
        Row::decode(&self.map.bytes()[start..start + ROW])
    }

    /// The number of rows.
    pub fn rows(&self) -> usize {
        self.rows
    }

    /// The origin id of row `at`.
    pub fn origin(&self, at: usize) -> [u8; 32] {
        self.origins[usize::from(self.row(at).origin)]
    }

    /// The row of the `kind` entry named `name` whose origin `admit` takes.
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

    /// Row `at`'s local revision (if any) and raw payload bytes, unchecked.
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

    /// Whether this local pack contains any revised mutable entries.
    pub(crate) fn has_revised(&self) -> bool {
        self.has_revised
    }

    /// The highest valid logical write revision in this pack, or 0 if none.
    /// Used only to recover a missing or damaged revision counter.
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

    /// Row `at`'s bytes, `None` when its check fails or the pack's
    /// payloads are not held here. The check runs on the row's first use in
    /// this process: a signed pack's against the row's SHA-256.
    pub fn entry(&self, at: usize) -> Option<Bytes> {
        self.entry_revised(at).map(|(_, bytes)| bytes)
    }

    /// Row `at`'s local logical write revision (if any) and payload bytes.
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

    /// Whether `bytes` are row `at`'s: its SHA-256 in a signed pack, else
    /// its xxh3.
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

/// The `HEAD` of a pack with `sections` index sections and `flags`.
fn head(sections: u32, flags: u32) -> Vec<u8> {
    let mut head = Vec::with_capacity(HEAD);
    head.extend_from_slice(MAGIC);
    head.extend_from_slice(&FORMAT.to_le_bytes());
    head.extend_from_slice(&flags.to_le_bytes());
    head.extend_from_slice(&sections.to_le_bytes());
    head.extend_from_slice(&[0; 4]);
    head
}

/// Where the index of the whole pack `bytes` starts: its `ROWS`.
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

/// One entry to write: its kind, name, origin id, optional local logical write
/// revision (for mutable cache entries only), and its bytes.
pub struct Put<B> {
    pub kind: u8,
    pub name: [u8; 32],
    pub origin: [u8; 32],
    pub revision: Option<u64>,
    pub bytes: B,
}

/// Write `entries` as one pack to `file` under `key`. Entries are sorted
/// here; of two with the same name, kind and origin the highest revision
/// (breaking ties by the first) is kept. Returns the pack's length.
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

/// Write `entries` as one pack to `out`, sealed by `seal`: a signed pack
/// carries the `HASH` section. Returns the pack's length.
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

/// Complete `tail`, holding its first `TAIL_FIELDS` bytes, with the root,
/// the check and `END`, and return the `AUTH` section `auth` gives over the
/// root, which goes between the index and the tail.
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

/// Open `path` for reading without following a symlink.
pub fn open(path: &Path) -> io::Result<File> {
    fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)
}

#[cfg(any(test, feature = "test-internals"))]
#[path = "hpack_tests.rs"]
pub mod tests;
