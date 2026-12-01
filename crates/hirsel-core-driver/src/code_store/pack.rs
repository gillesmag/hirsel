//! A cache code store's objects, one immutable pack file per commit.
//!
//! A pack is `HEADER payload* index TRAILER`:
//!
//! - `HEADER`: `MAGIC` and the format version (16 bytes).
//! - each payload: one object's bytes, back to back.
//! - `index`: one `ENTRY`-byte row per object, sorted by kind code and
//!   name: kind code (u8, 7 zero bytes), the object's 32-byte name, its
//!   payload's offset and length, and the xxh3-64 of its payload.
//! - `TRAILER`: the index offset, the row count, the xxh3-64 of the header
//!   and index, and `END`.
//!
//! Objects are named by their SHA-256 (`ObjectKind::hash`), which recipes
//! carry and admission verifies; the pack's own checks are xxh3-64, which
//! detect damage and name nothing (`store::checksum`).
//!
//! A cache store's packs are blobs of the per-user content store, named by
//! the SHA-256 of their bytes, and its pack set is a record there listing
//! each pack with its sequence number. A durable store's packs, if it holds
//! any, are files `packs/<sequence>-<xxh3>.pack`, which it only reads.
//!
//! Nothing is synced (cache, FOR-SAM #20): a pack is written whole to a
//! locked temporary of the content store and renamed to its blob name, and
//! the pack set is rewritten under the store's `packs.lock`. After a power
//! loss the renamed file may be short, zero-filled or torn, or a pack the set
//! names may be gone (collected).
//! A pack whose header, trailer or index check fails is ignored; a row whose
//! payload check fails is absent. Either way the object is a miss and the
//! next build writes it again; damaged bytes are never served. A row is
//! checked on its first use in a process; packs are never written in place,
//! so a checked row stays good while its file is open.
//!
//! Each commit appends one immutable data segment. A resident reader merges
//! only the newest segments' indexes into geometrically sized runs. Each
//! lookup probes at most `MAX_RUNS` maps. Segment payloads stay in the blobs
//! that first held them. A cache reader opens a segment only while using it.
use super::ObjectKind;
use crate::store::{Bare, Store, checksum};
use hirsel_core_ids::ContentHash;
use rustc_hash::FxHashMap;
use sha2::{Digest, Sha256};
use std::fs::{self, File};
use std::hash::Hasher;
use std::io::{self, BufWriter, Write};
use std::os::unix::fs::{FileExt, MetadataExt};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use twox_hash::XxHash3_64;

const MAGIC: &[u8; 12] = b"HIRSEL-PACK\0";
const VERSION: u32 = 1;
const HEADER: usize = 16;
const ENTRY: usize = 64;
const TRAILER: usize = 32;
const END: &[u8; 8] = b"HPACKEND";
const SUFFIX: &str = ".pack";
const MAX_RUNS: usize = 8;
const RATIO: u64 = 4;
type Key = (u8, [u8; 32]);

#[derive(Clone, Copy)]
struct Entry {
    kind: u8,
    hash: [u8; 32],
    offset: u64,
    len: u64,
    check: u64,
}

impl Entry {
    fn key(&self) -> Key {
        (self.kind, self.hash)
    }

    fn encode(&self, out: &mut Vec<u8>) {
        out.push(self.kind);
        out.extend_from_slice(&[0; 7]);
        out.extend_from_slice(&self.hash);
        out.extend_from_slice(&self.offset.to_le_bytes());
        out.extend_from_slice(&self.len.to_le_bytes());
        out.extend_from_slice(&self.check.to_le_bytes());
    }

    fn decode(row: &[u8]) -> Self {
        let word = |at: usize| u64::from_le_bytes(row[at..at + 8].try_into().unwrap());
        Self {
            kind: row[0],
            hash: row[8..40].try_into().unwrap(),
            offset: word(40),
            len: word(48),
            check: word(56),
        }
    }
}

/// One pack's rows, read and checked from its file.
struct Pack {
    name: String,
    sequence: u64,
    /// The pack's blob, in a cache store.
    blob: Bare,
    path: PathBuf,
    pinned: Option<File>,
    stamp: Stamp,
    bytes: u64,
    entries: Vec<Entry>,
    /// Rows whose payload check passed in this process.
    checked: Vec<bool>,
}

/// A checked cache row belongs to this incarnation of its immutable blob.
/// The collector may unlink a cold segment between requests.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Stamp(u64, u64, u64, i64, i64);

impl Stamp {
    fn of(metadata: &fs::Metadata) -> Self {
        Self(
            metadata.dev(),
            metadata.ino(),
            metadata.len(),
            metadata.mtime(),
            metadata.mtime_nsec(),
        )
    }
}

impl Pack {
    /// The pack at `path`, or `None` when it is not a whole pack.
    fn open(path: &Path, name: String, sequence: u64, blob: Bare) -> io::Result<Option<Self>> {
        let file = match File::open(path) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        };
        let metadata = file.metadata()?;
        let bytes = metadata.len();
        let Some(entries) = read_index(&file, bytes)? else {
            return Ok(None);
        };
        let checked = vec![false; entries.len()];
        crate::store::collect::touch(&file);
        Ok(Some(Self {
            name,
            sequence,
            blob,
            path: path.to_owned(),
            pinned: (blob == Bare::default()).then_some(file),
            stamp: Stamp::of(&metadata),
            bytes,
            entries,
            checked,
        }))
    }

    fn current(&self) -> io::Result<bool> {
        if self.pinned.is_some() {
            return Ok(true);
        }
        match fs::metadata(&self.path) {
            Ok(found) => Ok(Stamp::of(&found) == self.stamp),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(error),
        }
    }

    /// Row `at`'s payload, `None` when its check fails.
    fn payload(&mut self, at: usize) -> io::Result<Option<Vec<u8>>> {
        let entry = self.entries[at];
        let opened;
        let file = if let Some(file) = &self.pinned {
            file
        } else {
            opened = match File::open(&self.path) {
                Ok(file) => file,
                Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
                Err(error) => return Err(error),
            };
            if Stamp::of(&opened.metadata()?) != self.stamp {
                return Ok(None);
            }
            &opened
        };
        crate::meter::trace::code_object(entry.kind, ContentHash(entry.hash));
        let mut bytes = vec![0; entry.len as usize];
        match file.read_exact_at(&mut bytes, entry.offset) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
            Err(error) => return Err(error),
        }
        if checksum(&bytes) != entry.check {
            return Ok(None);
        }
        self.checked[at] = true;
        Ok(Some(bytes))
    }

    /// Whether row `at` is whole, reading it on its first use.
    fn whole(&mut self, at: usize) -> io::Result<bool> {
        if self.checked[at] {
            self.current()
        } else {
            Ok(self.payload(at)?.is_some())
        }
    }
}

/// The header, index and trailer checks of a pack `bytes` long: its rows,
/// each within the payload area, or `None`.
fn read_index(file: &File, bytes: u64) -> io::Result<Option<Vec<Entry>>> {
    if bytes < (HEADER + TRAILER) as u64 {
        return Ok(None);
    }
    let mut trailer = [0; TRAILER];
    file.read_exact_at(&mut trailer, bytes - TRAILER as u64)?;
    let word = |at: usize| u64::from_le_bytes(trailer[at..at + 8].try_into().unwrap());
    let (index, count, check) = (word(0), word(8), word(16));
    let index_end = bytes - TRAILER as u64;
    if &trailer[24..] != END
        || index < HEADER as u64
        || index > index_end
        || count.checked_mul(ENTRY as u64) != Some(index_end - index)
    {
        return Ok(None);
    }
    let mut header = vec![0; HEADER];
    file.read_exact_at(&mut header, 0)?;
    let mut rows = vec![0; (index_end - index) as usize];
    file.read_exact_at(&mut rows, index)?;
    header.extend_from_slice(&rows);
    if header[..12] != MAGIC[..]
        || u32::from_le_bytes(header[12..16].try_into().unwrap()) != VERSION
        || checksum(&header) != check
    {
        return Ok(None);
    }
    let entries = rows
        .chunks_exact(ENTRY)
        .map(Entry::decode)
        .collect::<Vec<_>>();
    let ordered = entries.windows(2).all(|w| w[0].key() < w[1].key());
    let inside = entries.iter().all(|entry| {
        entry.offset >= HEADER as u64
            && entry
                .offset
                .checked_add(entry.len)
                .is_some_and(|end| end <= index)
    });
    Ok((ordered && inside).then_some(entries))
}

/// Write sorted, unique rows directly to the unpublished pack, a blob of
/// `store`. Keep the index in memory and hash the payloads as they are
/// written.
fn write_pack<B: AsRef<[u8]>>(
    store: &Store,
    sequence: u64,
    rows: impl Iterator<Item = io::Result<(Key, B)>>,
) -> io::Result<Pack> {
    let (path, blob, bytes, entries) = store.publish_to(|file| {
        let mut file = BufWriter::new(file);
        let mut hash = XxHash3_64::default();
        let mut name = Sha256::new();
        let mut write = |bytes: &[u8]| {
            file.write_all(bytes)?;
            hash.write(bytes);
            name.update(bytes);
            Ok::<(), io::Error>(())
        };
        let mut index = Vec::new();
        index.extend_from_slice(MAGIC);
        index.extend_from_slice(&VERSION.to_le_bytes());
        write(&index)?;
        let mut offset = HEADER as u64;
        let mut entries = Vec::new();
        for row in rows {
            let ((kind, hash), bytes) = row?;
            let bytes = bytes.as_ref();
            let entry = Entry {
                kind,
                hash,
                offset,
                len: bytes.len() as u64,
                check: checksum(bytes),
            };
            offset += entry.len;
            entry.encode(&mut index);
            entries.push(entry);
            write(bytes)?;
        }
        write(&index[HEADER..])?;
        write(&offset.to_le_bytes())?;
        write(&(entries.len() as u64).to_le_bytes())?;
        write(&checksum(&index).to_le_bytes())?;
        write(END)?;
        file.flush()?;
        let bytes = offset + (index.len() - HEADER + TRAILER) as u64;
        let blob = Bare {
            address: ContentHash(name.finalize().into()),
            check: hash.finish(),
        };
        let path = store.blob_path(blob.address);
        Ok((path.clone(), (path, blob, bytes, entries)))
    })?;
    let stamp = Stamp::of(&fs::metadata(&path).map_err(|e| store.failed(&path, e))?);
    Ok(Pack {
        name: blob_name(blob),
        sequence,
        blob,
        path,
        stamp,
        pinned: None,
        bytes,
        checked: vec![true; entries.len()],
        entries,
    })
}

fn blob_name(blob: Bare) -> String {
    crate::native::selection(blob.address)
}

fn sequence(name: &str) -> Option<u64> {
    let stem = name.strip_suffix(SUFFIX)?;
    let (sequence, check) = stem.split_once('-')?;
    (sequence.len() == 16 && check.len() == 16)
        .then(|| u64::from_str_radix(sequence, 16).ok())
        .flatten()
        .filter(|_| u64::from_str_radix(check, 16).is_ok())
}

/// Objects put since the last commit.
#[derive(Default)]
struct Pending {
    rows: FxHashMap<Key, Arc<[u8]>>,
}

/// Where a store's packs are listed.
enum Source {
    /// A durable store's `packs/` directory, read only.
    Directory(PathBuf),
    /// A cache store's pack set: a record of the content store under `set`.
    Set { store: Store, set: ContentHash },
}

/// One search index over a contiguous sequence of segments, oldest first.
#[derive(Default)]
struct Run {
    bytes: u64,
    rows: FxHashMap<Key, Vec<(usize, usize)>>,
}

fn index_segment(runs: &mut Vec<Run>, at: usize, pack: &Pack) {
    let mut run = Run {
        bytes: pack.bytes,
        ..Run::default()
    };
    for (row, entry) in pack.entries.iter().enumerate() {
        run.rows.insert(entry.key(), vec![(at, row)]);
    }
    runs.push(run);
    let from = merge_from(&runs.iter().map(|r| r.bytes).collect::<Vec<_>>());
    let newer = runs.split_off(from + 1);
    let base = &mut runs[from];
    for run in newer {
        base.bytes += run.bytes;
        for (key, rows) in run.rows {
            base.rows.entry(key).or_default().extend(rows);
        }
    }
}

/// The packs of one code store, as this process has read them, and the
/// objects it has put but not committed.
pub(crate) struct Packs {
    source: Source,
    listed: bool,
    packs: Vec<Pack>,
    runs: Vec<Run>,
    pending: Pending,
}

const SET_SCHEMA: u32 = 2;

impl Packs {
    /// A durable store's packs, in `root/packs`.
    pub(super) fn new(root: &Path) -> Self {
        Self::of(Source::Directory(root.join("packs")))
    }

    /// The cache store `name`'s packs in the content store `store`.
    pub(super) fn cache(store: Store, name: &str) -> Self {
        let set = ContentHash::of_parts("hirsel.code-pack-set.v1", [name.as_bytes()]);
        Self::of(Source::Set { store, set })
    }

    fn of(source: Source) -> Self {
        Self {
            source,
            listed: false,
            packs: Vec::new(),
            runs: Vec::new(),
            pending: Pending::default(),
        }
    }

    /// List the packs again on the next lookup: another process may have
    /// committed or merged since this one last listed them.
    pub(crate) fn relist(&mut self) {
        self.listed = false;
    }

    /// The packs listed now: name, sequence, file and blob.
    fn listing(&self) -> io::Result<Vec<(String, u64, PathBuf, Bare)>> {
        let mut listed = Vec::new();
        match &self.source {
            Source::Directory(directory) => {
                let rows = match fs::read_dir(directory) {
                    Ok(rows) => rows,
                    Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(listed),
                    Err(error) => return Err(error),
                };
                for row in rows {
                    if let Ok(name) = row?.file_name().into_string()
                        && let Some(sequence) = sequence(&name)
                    {
                        let path = directory.join(&name);
                        listed.push((name, sequence, path, Bare::default()));
                    }
                }
            }
            Source::Set { store, set } => {
                let set = store
                    .get(*set)?
                    .and_then(|bytes| crate::decode::<(u32, Vec<(u64, Bare)>)>(&bytes))
                    .filter(|(schema, _)| *schema == SET_SCHEMA)
                    .map(|(_, packs)| packs)
                    .unwrap_or_default();
                for (sequence, blob) in set {
                    listed.push((
                        blob_name(blob),
                        sequence,
                        store.blob_path(blob.address),
                        blob,
                    ));
                }
            }
        }
        Ok(listed)
    }

    /// Read the packs listed that are not read yet, in sequence order, and
    /// let go of those a merge absorbed. A merge writes its pack before the
    /// listing stops naming the packs it absorbs, so their rows are listed.
    fn list(&mut self) -> io::Result<()> {
        self.listed = true;
        let mut listed = self.listing()?;
        listed.sort_by_key(|(_, sequence, ..)| *sequence);
        let extends = self.packs.len() <= listed.len()
            && self
                .packs
                .iter()
                .zip(&listed)
                .all(|(p, (name, ..))| &p.name == name)
            && self.packs.iter().try_fold(true, |current, pack| {
                Ok::<_, io::Error>(current && pack.current()?)
            })?;
        let mut previous: FxHashMap<_, _> = if extends {
            FxHashMap::default()
        } else {
            self.runs.clear();
            self.packs
                .drain(..)
                .map(|pack| (pack.name.clone(), pack))
                .collect()
        };
        for (name, sequence, path, blob) in listed.into_iter().skip(self.packs.len()) {
            let pack = match previous.remove(&name) {
                Some(pack) if pack.current()? => Some(pack),
                _ => Pack::open(&path, name, sequence, blob)?,
            };
            if let Some(pack) = pack {
                index_segment(&mut self.runs, self.packs.len(), &pack);
                self.packs.push(pack);
            }
        }
        Ok(())
    }

    /// Probe candidate entries newest first. A damaged segment is a cache miss.
    fn lookup<T>(
        &mut self,
        key: Key,
        mut probe: impl FnMut(&mut Pack, usize) -> io::Result<Option<T>>,
    ) -> io::Result<Option<T>> {
        if !self.listed {
            self.list()?;
        }
        for run in self.runs.iter().rev() {
            if let Some(locations) = run.rows.get(&key) {
                for &(pack, row) in locations.iter().rev() {
                    if let Some(found) = probe(&mut self.packs[pack], row)? {
                        return Ok(Some(found));
                    }
                }
            }
        }
        Ok(None)
    }

    /// Whether this store holds a whole `kind` object named `hash` of `len`
    /// bytes, committed or pending.
    pub(super) fn contains(
        &mut self,
        kind: ObjectKind,
        hash: ContentHash,
        len: u64,
    ) -> io::Result<bool> {
        let key = (kind.code(), hash.0);
        if let Some(bytes) = self.pending.rows.get(&key) {
            return Ok(bytes.len() as u64 == len);
        }
        Ok(self.lookup(key, |pack, row| {
            Ok(pack.whole(row)?.then_some(pack.entries[row].len))
        })? == Some(len))
    }

    /// The bytes of the `kind` object named `hash`; a miss lists the packs
    /// again to discover another publisher’s segments.
    pub(super) fn read(
        &mut self,
        kind: ObjectKind,
        hash: ContentHash,
    ) -> io::Result<Option<Vec<u8>>> {
        let key = (kind.code(), hash.0);
        if let Some(bytes) = self.pending.rows.get(&key) {
            crate::meter::trace::code_object(kind.code(), hash);
            return Ok(Some(bytes.to_vec()));
        }
        if let Some(bytes) = self.lookup(key, Pack::payload)? {
            return Ok(Some(bytes));
        }
        self.list()?;
        self.lookup(key, Pack::payload)
    }

    /// Hold `bytes` as the `kind` object `hash` until the next commit.
    pub(super) fn put(
        &mut self,
        kind: ObjectKind,
        hash: ContentHash,
        bytes: impl FnOnce() -> Arc<[u8]>,
    ) {
        self.pending
            .rows
            .entry((kind.code(), hash.0))
            .or_insert_with(bytes);
    }

    /// Write the pending objects as one pack blob, merge the newest indexes
    /// and rewrite the pack set, under the content store's `packs.lock`.
    /// Nothing is synced. A durable store's objects are written by `put`.
    pub(super) fn commit(&mut self) -> io::Result<()> {
        let Source::Set { store, set } = &self.source else {
            return Ok(());
        };
        if self.pending.rows.is_empty() {
            return Ok(());
        }
        let (store, set) = (store.clone(), *set);
        let _held = store.hold("packs.lock")?;
        self.listed = false;
        self.list()?;
        let mut rows = self.pending.rows.iter().collect::<Vec<_>>();
        rows.sort_unstable_by_key(|(key, _)| **key);
        let sequence = self
            .packs
            .iter()
            .map(|pack| pack.sequence)
            .max()
            .map_or(0, |last| last + 1);
        let pack = write_pack(
            &store,
            sequence,
            rows.into_iter().map(|(&key, bytes)| Ok((key, bytes))),
        )?;
        index_segment(&mut self.runs, self.packs.len(), &pack);
        self.packs.push(pack);
        let mut listed = Vec::with_capacity(self.packs.len());
        for segment in &self.packs {
            if segment.current()? {
                listed.push((segment.sequence, segment.blob));
            }
        }
        store.put_keyed(set, &crate::encode(&(SET_SCHEMA, listed))?)?;
        self.pending.rows.clear();
        Ok(())
    }
}

/// The first pack of the newest run to merge, given every pack's size
/// oldest first: the run grows while the pack before it is smaller than
/// `RATIO` times the run, or while more than `MAX_RUNS` would remain.
fn merge_from(sizes: &[u64]) -> usize {
    let mut from = sizes.len().saturating_sub(1);
    let mut run = sizes.last().copied().unwrap_or(0);
    while from > 0 && (sizes[from - 1] < RATIO.saturating_mul(run) || from + 1 > MAX_RUNS) {
        from -= 1;
        run += sizes[from];
    }
    from
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    /// Each record boundary of a pack: the header's end, each payload's
    /// start and end, each index row's start, the trailer's start, the end.
    pub(in crate::code_store) fn boundaries(bytes: &[u8]) -> Vec<usize> {
        let index_end = bytes.len() - TRAILER;
        let index =
            u64::from_le_bytes(bytes[index_end..index_end + 8].try_into().unwrap()) as usize;
        let mut cuts = vec![0, HEADER, index_end, bytes.len()];
        for row in bytes[index..index_end].chunks_exact(ENTRY) {
            let entry = Entry::decode(row);
            cuts.extend([entry.offset as usize, (entry.offset + entry.len) as usize]);
        }
        cuts.extend((index..index_end).step_by(ENTRY));
        cuts.sort_unstable();
        cuts.dedup();
        cuts
    }

    /// The merge rule keeps at most `MAX_RUNS` packs, each at least
    /// `RATIO` times the next newer one, over a run of commits of varied
    /// sizes. Oracle: the invariant itself, checked after each commit; a
    /// merged pack is the sum of its parts.
    #[test]
    fn merged_packs_stay_few_and_geometric() {
        let mut sizes: Vec<u64> = Vec::new();
        for commit in 0..2000u64 {
            sizes.push(1 + (commit * 7919) % 97);
            let from = merge_from(&sizes);
            let merged = sizes.drain(from..).sum();
            sizes.push(merged);
            assert!(sizes.len() <= MAX_RUNS, "{sizes:?}");
            for pair in sizes.windows(2) {
                assert!(pair[0] >= RATIO * pair[1], "commit {commit}: {sizes:?}");
            }
        }
    }
}
