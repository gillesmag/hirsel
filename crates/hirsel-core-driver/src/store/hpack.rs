//! `.hpack`: the one pack format of the local store and the depot.
//!
//! A pack is `HEAD payload* ROWS FANO ORIG TAIL`:
//!
//! - `HEAD` (24 bytes): `MAGIC`, the format `FORMAT` (u32), flags (u32,
//!   zero), the number of index sections (u32) and four zero bytes.
//! - each payload: one entry's stored bytes, starting 8-aligned.
//! - `ROWS`: one `ROW`-byte row per entry: kind (u8), encoding (u8), origin
//!   (u16, an index into `ORIG`), four zero bytes, the entry's 32-byte name,
//!   its payload's offset (u64), stored and raw lengths (u32 each) and the
//!   xxh3-64 of its stored bytes. Rows are sorted by name, then kind, then
//!   origin, and each such triple appears once.
//! - `FANO`: `2^k` u32 bucket ends over the top `k` bits of the name, with
//!   `k = clamp(floor(log2 n) - 2, 0, 16)` for `n` rows, so a lookup reads
//!   one bucket of about four rows.
//! - `ORIG`: 32-byte origin ids. Row origin 0 is `LOCAL`.
//! - `TAIL` (`TAIL` bytes): the rows' offset (u64), the row and origin
//!   counts (u32 each), `k` (u32) and four zero bytes; the index root; the
//!   authenticator's kind (u8, seven zero bytes) and its 64 bytes; the
//!   xxh3-64 of `HEAD` and every byte from `ROWS` to here; `END`.
//!
//! The index root is the SHA-256 of `HEAD`, the index sections and the
//! tail's first 24 bytes, so it covers every row and through each row's
//! xxh3 its payload. The authenticator vouches for the root: `Mac`, the
//! HMAC-SHA256 of the root under this store's key (`Key`), which no copy of
//! the cache carries. The xxh3 check guards the index against damage; a
//! row's own check guards its payload and runs on the row's first use.
//!
//! A pack is read through a read-only private mapping, so an entry is a
//! slice of the mapping with no copy. Packs are written whole under a
//! temporary name and renamed in, never written in place, so a mapped pack
//! never changes under its reader.
use ring::hmac;
use sha2::{Digest, Sha256};
use std::fs::{self, File};
use std::hash::Hasher;
use std::io::{self, BufWriter, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use twox_hash::XxHash3_64;

const MAGIC: &[u8; 8] = b"HIRSELPK";
const FORMAT: u32 = 1;
const HEAD: usize = 24;
const ROW: usize = 64;
const TAIL: usize = 144;
const END: &[u8; 8] = b"HPACKEND";
/// The index sections: `ROWS`, `FANO` and `ORIG`.
const SECTIONS: u32 = 3;
/// The tail's fields the root covers: offsets and counts.
const TAIL_FIELDS: usize = 24;
/// Where the authenticator's kind sits in the tail.
const TAIL_AUTH: usize = TAIL_FIELDS + 32;
/// Where the xxh3 check sits in the tail.
const TAIL_CHECK: usize = TAIL - 16;
/// Encoding 0: the stored bytes are the entry's bytes.
const RAW: u8 = 0;
/// Authenticator kind 1: HMAC-SHA256 of the root under the store key.
const MAC: u8 = 1;
const ALIGN: u64 = 8;

/// The origin of every entry this store's own processes wrote.
pub(crate) const LOCAL: [u8; 32] = [0; 32];

/// The xxh3-64 every check in a pack uses.
fn xxh3(bytes: &[u8]) -> u64 {
    XxHash3_64::oneshot(bytes)
}

/// This store's Mac key: 32 random bytes in the user's state directory,
/// outside every cache, so a cache copied from elsewhere fails its Mac.
#[derive(Clone)]
pub(crate) struct Key(Arc<hmac::Key>);

impl Key {
    /// The key at `path`, created on first use. Only its creation is synced.
    pub(crate) fn at(path: &Path) -> io::Result<Self> {
        static KEYS: LazyLock<Mutex<rustc_hash::FxHashMap<PathBuf, Key>>> =
            LazyLock::new(Default::default);
        let mut keys = KEYS.lock().unwrap();
        if let Some(key) = keys.get(path) {
            return Ok(key.clone());
        }
        let key = Self::of(&load_or_create(path)?);
        keys.insert(path.to_owned(), key.clone());
        Ok(key)
    }

    /// The user's store key: `$XDG_STATE_HOME/hirsel/store.key`, else
    /// `$HOME/.local/state/hirsel/store.key`.
    pub(crate) fn user() -> io::Result<Self> {
        let state = std::env::var_os("XDG_STATE_HOME")
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
            .or_else(|| {
                std::env::var_os("HOME")
                    .map(PathBuf::from)
                    .filter(|home| home.is_absolute())
                    .map(|home| home.join(".local/state"))
            })
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::NotFound,
                    "the store key needs XDG_STATE_HOME or HOME to be an absolute path",
                )
            })?;
        Self::at(&state.join("hirsel/store.key"))
    }

    /// The key of a product's packs: a store made to be copied, installed
    /// and read by other users, so no secret can vouch for it. Its key is
    /// public, and its trust is its filesystem's; the Mac still refuses a
    /// pack damaged or cut short.
    pub(crate) fn product() -> Self {
        static PRODUCT: LazyLock<Key> =
            LazyLock::new(|| Key::of(&Sha256::digest(b"hirsel.product-packs.v1").into()));
        PRODUCT.clone()
    }

    pub(crate) fn of(bytes: &[u8; 32]) -> Self {
        Self(Arc::new(hmac::Key::new(hmac::HMAC_SHA256, bytes)))
    }

    fn sign(&self, root: &[u8; 32]) -> [u8; 32] {
        hmac::sign(&self.0, root).as_ref().try_into().unwrap()
    }

    fn verifies(&self, root: &[u8; 32], tag: &[u8]) -> bool {
        hmac::verify(&self.0, root, tag).is_ok()
    }
}

fn load_or_create(path: &Path) -> io::Result<[u8; 32]> {
    let named =
        |error: io::Error| io::Error::new(error.kind(), format!("{}: {error}", path.display()));
    let read = |path: &Path| -> io::Result<[u8; 32]> {
        let bytes = fs::read(path)?;
        bytes.as_slice().try_into().map_err(|_| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("the store key holds {} bytes, not 32", bytes.len()),
            )
        })
    };
    match read(path) {
        Ok(key) => return Ok(key),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(named(error)),
    }
    let parent = path.parent().expect("the store key has a directory");
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(parent)
        .map_err(named)?;
    let mut key = [0; 32];
    ring::rand::SecureRandom::fill(&ring::rand::SystemRandom::new(), &mut key)
        .map_err(|_| named(io::Error::other("no random bytes for the store key")))?;
    let mut staged = tempfile::Builder::new()
        .prefix(".store.key-")
        .permissions(fs::Permissions::from_mode(0o600))
        .tempfile_in(parent)
        .map_err(named)?;
    staged.write_all(&key).map_err(named)?;
    staged.as_file().sync_all().map_err(named)?;
    match staged.persist_noclobber(path) {
        Ok(_) => File::open(parent)
            .and_then(|dir| dir.sync_all())
            .map_err(named)?,
        // Another process created it first; its key is the store's.
        Err(error) if error.error.kind() == io::ErrorKind::AlreadyExists => {
            key = read(path).map_err(named)?
        }
        Err(error) => return Err(named(error.error)),
    }
    Ok(key)
}

/// A read-only private mapping of a whole pack file.
struct Map {
    at: *const u8,
    len: usize,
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
        Ok(Self { at: at.cast(), len })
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

/// One entry's bytes: a slice of its pack's mapping.
#[derive(Clone)]
pub(crate) struct Bytes {
    map: Arc<Map>,
    start: usize,
    len: usize,
}

impl AsRef<[u8]> for Bytes {
    fn as_ref(&self) -> &[u8] {
        &self.map.bytes()[self.start..self.start + self.len]
    }
}

/// One row of a pack's index.
#[derive(Clone, Copy)]
pub(crate) struct Row {
    pub kind: u8,
    encoding: u8,
    origin: u16,
    pub name: [u8; 32],
    offset: u64,
    stored: u32,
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
    (HEAD + TAIL + LOCAL.len()) as u64 + (4u64 << fano_bits(rows))
}

fn serialized_bytes(payload: u64, rows: usize, foreign: usize) -> u64 {
    base_bytes(rows) + payload + rows as u64 * ROW as u64 + foreign as u64 * LOCAL.len() as u64
}

/// Exact serialized size of distinct entries, including payload padding.
#[derive(Default)]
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
        if serialized_bytes(payload, rows, foreign) > limit {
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

/// A pack whose index checked and whose authenticator verified.
pub(crate) struct Pack {
    map: Arc<Map>,
    rows_at: usize,
    rows: usize,
    bits: u32,
    origins: Vec<[u8; 32]>,
    /// Rows whose payload check passed in this process.
    checked: Box<[AtomicBool]>,
}

impl Pack {
    /// The pack in `file`, or `None` when it is not a whole pack this
    /// store's `key` vouches for.
    pub(crate) fn open(file: &File, key: &Key) -> io::Result<Option<Self>> {
        let len = file.metadata()?.len();
        let Ok(len) = usize::try_from(len) else {
            return Ok(None);
        };
        if len < HEAD + TAIL {
            return Ok(None);
        }
        let map = Arc::new(Map::of(file, len)?);
        Ok(Self::check(map, key))
    }

    fn check(map: Arc<Map>, key: &Key) -> Option<Self> {
        let bytes = map.bytes();
        let tail_at = bytes.len() - TAIL;
        let tail = &bytes[tail_at..];
        let half = |at: usize| u32::from_le_bytes(tail[at..at + 4].try_into().unwrap()) as usize;
        let head = &bytes[..HEAD];
        if &head[..8] != MAGIC
            || u32::from_le_bytes(head[8..12].try_into().unwrap()) != FORMAT
            || head[12..16] != [0; 4]
            || u32::from_le_bytes(head[16..20].try_into().unwrap()) != SECTIONS
            || head[20..24] != [0; 4]
            || &tail[TAIL - 8..] != END
        {
            return None;
        }
        let mut check = XxHash3_64::default();
        check.write(head);
        let rows_at = usize::try_from(u64::from_le_bytes(tail[..8].try_into().unwrap())).ok()?;
        if rows_at < HEAD || rows_at > tail_at {
            return None;
        }
        check.write(&bytes[rows_at..tail_at + TAIL_CHECK]);
        if check.finish().to_le_bytes() != tail[TAIL_CHECK..TAIL_CHECK + 8] {
            return None;
        }
        let (rows, origins, bits) = (half(8), half(12), half(16) as u32);
        if bits != fano_bits(rows)
            || origins == 0
            || tail[20..24] != [0; 4]
            || tail[TAIL_AUTH + 1..TAIL_AUTH + 8] != [0; 7]
            || tail[TAIL_AUTH + 40..TAIL_CHECK] != [0; 32]
        {
            return None;
        }
        let fano_at = rows_at.checked_add(rows.checked_mul(ROW)?)?;
        let orig_at = fano_at + (4 << bits);
        if orig_at.checked_add(origins * 32) != Some(tail_at) {
            return None;
        }
        let root = root(head, &bytes[rows_at..tail_at], &tail[..TAIL_FIELDS]);
        if root[..] != tail[TAIL_FIELDS..TAIL_AUTH]
            || tail[TAIL_AUTH] != MAC
            || !key.verifies(&root, &tail[TAIL_AUTH + 8..TAIL_AUTH + 40])
        {
            return None;
        }
        let origins = bytes[orig_at..tail_at].as_chunks::<32>().0.to_vec();
        // The key vouches that this store wrote the index, so its order,
        // fan-out and bounds are the writer's.
        Some(Self {
            rows_at,
            rows,
            bits,
            checked: (0..rows).map(|_| AtomicBool::new(false)).collect(),
            map: map.clone(),
            origins,
        })
    }

    /// Row `at` of the index.
    pub(crate) fn row(&self, at: usize) -> Row {
        let start = self.rows_at + at * ROW;
        Row::decode(&self.map.bytes()[start..start + ROW])
    }

    /// The number of rows.
    pub(crate) fn rows(&self) -> usize {
        self.rows
    }

    /// The origin id of row `at`.
    pub(crate) fn origin(&self, at: usize) -> [u8; 32] {
        self.origins[usize::from(self.row(at).origin)]
    }

    /// The row of the `kind` entry named `name` whose origin `admit` takes.
    pub(crate) fn find(
        &self,
        kind: u8,
        name: &[u8; 32],
        admit: impl Fn(&[u8; 32]) -> bool,
    ) -> Option<usize> {
        let fano_at = self.rows_at + self.rows * ROW;
        let end_of = |bucket: usize| {
            let at = fano_at + 4 * bucket;
            u32::from_le_bytes(self.map.bytes()[at..at + 4].try_into().unwrap()) as usize
        };
        let bucket = bucket(name, self.bits);
        let (mut low, high) = (
            if bucket == 0 { 0 } else { end_of(bucket - 1) },
            end_of(bucket),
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

    /// Row `at`'s stored bytes, unchecked.
    #[cfg(any(test, feature = "native-test-fixtures"))]
    pub(crate) fn raw(&self, at: usize) -> Vec<u8> {
        let row = self.row(at);
        let start = row.offset as usize;
        self.map.bytes()[start..start + row.stored as usize].to_vec()
    }

    /// Row `at`'s bytes, `None` when its check fails. The check runs on the
    /// row's first use in this process.
    pub(crate) fn entry(&self, at: usize) -> Option<Bytes> {
        let row = self.row(at);
        let bytes = Bytes {
            map: self.map.clone(),
            start: row.offset as usize,
            len: row.stored as usize,
        };
        if !self.checked[at].load(Ordering::Relaxed) {
            if xxh3(bytes.as_ref()) != row.check {
                return None;
            }
            self.checked[at].store(true, Ordering::Relaxed);
        }
        Some(bytes)
    }
}

fn root(head: &[u8], index: &[u8], fields: &[u8]) -> [u8; 32] {
    let mut root = Sha256::new();
    root.update(head);
    root.update(index);
    root.update(fields);
    root.finalize().into()
}

/// One entry to write: its kind, name and origin id, and its bytes.
pub(crate) struct Put<B> {
    pub kind: u8,
    pub name: [u8; 32],
    pub origin: [u8; 32],
    pub bytes: B,
}

/// Write `entries` as one pack to `file` under `key`. Entries are sorted
/// here; of two with the same name, kind and origin the first is kept.
/// Returns the pack's length.
pub(crate) fn write<B: AsRef<[u8]>>(
    file: &mut File,
    key: &Key,
    mut entries: Vec<Put<B>>,
) -> io::Result<u64> {
    let mut origins = vec![LOCAL];
    for entry in &entries {
        if !origins.contains(&entry.origin) {
            origins.push(entry.origin);
        }
    }
    let origin_of = |id: &[u8; 32]| origins.iter().position(|o| o == id).unwrap() as u16;
    entries.sort_by_key(|entry| (entry.name, entry.kind, origin_of(&entry.origin)));
    entries.dedup_by_key(|entry| (entry.name, entry.kind, entry.origin));
    let mut head = Vec::with_capacity(HEAD);
    head.extend_from_slice(MAGIC);
    head.extend_from_slice(&FORMAT.to_le_bytes());
    head.extend_from_slice(&0u32.to_le_bytes());
    head.extend_from_slice(&SECTIONS.to_le_bytes());
    head.extend_from_slice(&[0; 4]);
    let mut out = BufWriter::new(file);
    out.write_all(&head)?;
    let mut offset = HEAD as u64;
    let mut index = Vec::with_capacity(entries.len() * ROW);
    let bits = fano_bits(entries.len());
    let mut fano = vec![0u32; 1 << bits];
    for entry in &entries {
        let bytes = entry.bytes.as_ref();
        let len = u32::try_from(bytes.len()).map_err(|_| {
            io::Error::new(io::ErrorKind::InvalidInput, "a pack entry is at most 4 GiB")
        })?;
        Row {
            kind: entry.kind,
            encoding: RAW,
            origin: origin_of(&entry.origin),
            name: entry.name,
            offset,
            stored: len,
            raw: len,
            check: xxh3(bytes),
        }
        .encode(&mut index);
        fano[bucket(&entry.name, bits)] += 1;
        out.write_all(bytes)?;
        let padding = padded(bytes.len()) - u64::from(len);
        out.write_all(&[0; ALIGN as usize][..padding as usize])?;
        offset += u64::from(len) + padding;
    }
    let mut end = 0;
    for count in fano {
        end += count;
        index.extend_from_slice(&end.to_le_bytes());
    }
    for origin in &origins {
        index.extend_from_slice(origin);
    }
    let mut tail = Vec::with_capacity(TAIL);
    tail.extend_from_slice(&offset.to_le_bytes());
    tail.extend_from_slice(&(entries.len() as u32).to_le_bytes());
    tail.extend_from_slice(&(origins.len() as u32).to_le_bytes());
    tail.extend_from_slice(&bits.to_le_bytes());
    tail.extend_from_slice(&[0; 4]);
    seal(&head, &index, &mut tail, |root| key.sign(root));
    out.write_all(&index)?;
    out.write_all(&tail)?;
    out.flush()?;
    Ok(offset + (index.len() + TAIL) as u64)
}

/// Complete `tail`, holding its first `TAIL_FIELDS` bytes: the root, the
/// authenticator `sign` gives over it, the check and `END`.
fn seal(head: &[u8], index: &[u8], tail: &mut Vec<u8>, sign: impl FnOnce(&[u8; 32]) -> [u8; 32]) {
    tail.truncate(TAIL_FIELDS);
    let root = root(head, index, tail);
    tail.extend_from_slice(&root);
    tail.push(MAC);
    tail.extend_from_slice(&[0; 7]);
    tail.extend_from_slice(&sign(&root));
    tail.extend_from_slice(&[0; 32]);
    let mut check = XxHash3_64::default();
    check.write(head);
    check.write(index);
    check.write(tail);
    tail.extend_from_slice(&check.finish().to_le_bytes());
    tail.extend_from_slice(END);
}

/// Open `path` for reading without following a symlink.
pub(crate) fn open(path: &Path) -> io::Result<File> {
    fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Each record boundary of the pack `bytes`: the head's end, each
    /// payload's start and end, each row's start, each section's start, the
    /// tail's fields and the end.
    pub(crate) fn boundaries(bytes: &[u8]) -> Vec<usize> {
        let tail_at = bytes.len() - TAIL;
        let tail = &bytes[tail_at..];
        let rows_at = u64::from_le_bytes(tail[..8].try_into().unwrap()) as usize;
        let rows = u32::from_le_bytes(tail[8..12].try_into().unwrap()) as usize;
        let bits = u32::from_le_bytes(tail[16..20].try_into().unwrap());
        let fano_at = rows_at + rows * ROW;
        let orig_at = fano_at + (4 << bits);
        let mut cuts = vec![0, HEAD, fano_at, orig_at, tail_at, bytes.len()];
        for at in (rows_at..fano_at).step_by(ROW) {
            let row = Row::decode(&bytes[at..at + ROW]);
            cuts.extend([
                at,
                row.offset as usize,
                (row.offset + u64::from(row.stored)) as usize,
            ]);
        }
        cuts.extend([TAIL_FIELDS, TAIL_AUTH, TAIL_CHECK, TAIL - 8].map(|at| tail_at + at));
        cuts.sort_unstable();
        cuts.dedup();
        cuts
    }

    /// The range of every row of the pack `bytes`.
    fn rows_of(bytes: &[u8]) -> Vec<std::ops::Range<usize>> {
        let tail = &bytes[bytes.len() - TAIL..];
        let rows_at = u64::from_le_bytes(tail[..8].try_into().unwrap()) as usize;
        let rows = u32::from_le_bytes(tail[8..12].try_into().unwrap()) as usize;
        (0..rows)
            .map(|at| rows_at + at * ROW..rows_at + (at + 1) * ROW)
            .collect()
    }

    /// Replace the payload at `start` of the pack `bytes` with `forged`, of
    /// its length, and recompute everything but the Mac: its row's check,
    /// the root and the pack's check. What someone without the store key
    /// can forge.
    pub(crate) fn forge(bytes: &mut Vec<u8>, start: usize, forged: &[u8]) {
        let row = rows_of(bytes)
            .into_iter()
            .find(|row| Row::decode(&bytes[row.clone()]).offset == start as u64)
            .unwrap();
        bytes[start..start + forged.len()].copy_from_slice(forged);
        bytes[row.start + 56..row.end].copy_from_slice(&xxh3(forged).to_le_bytes());
        reseal_keeping_mac(bytes);
    }

    /// Give the row of the entry `name` of `origin` in the pack `bytes` the
    /// check `check` and seal the pack again under `key`: a pack whose index
    /// vouches for bytes its payload no longer holds.
    pub(crate) fn stale(
        bytes: &mut Vec<u8>,
        key: &Key,
        (kind, name): (u8, [u8; 32]),
        origin: [u8; 32],
        check: u64,
    ) {
        let tail_at = bytes.len() - TAIL;
        let tail = &bytes[tail_at..];
        let rows_at = u64::from_le_bytes(tail[..8].try_into().unwrap()) as usize;
        let rows = u32::from_le_bytes(tail[8..12].try_into().unwrap()) as usize;
        let bits = u32::from_le_bytes(tail[16..20].try_into().unwrap());
        let orig_at = rows_at + rows * ROW + (4 << bits);
        let row = rows_of(bytes)
            .into_iter()
            .find(|range| {
                let row = Row::decode(&bytes[range.clone()]);
                let at = orig_at + 32 * usize::from(row.origin);
                row.kind == kind && row.name == name && bytes[at..at + 32] == origin
            })
            .unwrap();
        bytes[row.start + 56..row.end].copy_from_slice(&check.to_le_bytes());
        let mut tail = bytes[tail_at..].to_vec();
        let head = bytes[..HEAD].to_vec();
        seal(&head, &bytes[rows_at..tail_at], &mut tail, |root| {
            key.sign(root)
        });
        bytes.truncate(tail_at);
        bytes.extend_from_slice(&tail);
    }

    /// Recompute the root and the check of the pack `bytes`, keeping its
    /// authenticator.
    fn reseal_keeping_mac(bytes: &mut Vec<u8>) {
        let tail_at = bytes.len() - TAIL;
        let rows_at = u64::from_le_bytes(bytes[tail_at..tail_at + 8].try_into().unwrap()) as usize;
        let mac: [u8; 32] = bytes[tail_at + TAIL_AUTH + 8..tail_at + TAIL_AUTH + 40]
            .try_into()
            .unwrap();
        let mut tail = bytes[tail_at..].to_vec();
        let head = bytes[..HEAD].to_vec();
        seal(&head, &bytes[rows_at..tail_at], &mut tail, |_| mac);
        bytes.truncate(tail_at);
        bytes.extend_from_slice(&tail);
    }
}
