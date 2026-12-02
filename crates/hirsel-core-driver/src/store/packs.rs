//! A pack directory: a bounded local store of `.hpack` packs (`hpack`).
//!
//! ```text
//! <root>/g<N>/<stamp>.hpack    the active generation
//! <root>/g<N-1>/<stamp>.hpack  the previous generation
//! <root>/tmp/                  packs being written, and generations being removed
//! ```
//!
//! A stamp is the write's time in nanoseconds and 64 random bits, in fixed
//! width hex, so stamps order packs by age. A process holds what it puts
//! and commits packs under `tmp/` before renaming them into the active
//! generation. It commits early to keep batches within `HOLD` and the
//! process's file size limit. An entry that cannot fit a pack stays in
//! memory for the live store. A read lists both generations and probes
//! packs newest first; an entry found only in the previous generation is
//! copied forward into the active one at the process's next commit.
//!
//! Collection is the copy-forward flip. After a commit, the committer sums
//! the active generation's allocated bytes. At `G`, half the capacity, it
//! makes `g<N+1>`, the next active generation (another process that made
//! it first flipped instead), and removes `g<N-1>` by renaming it under
//! `tmp/` first. What no process read during a whole generation is gone
//! after the flip; what was read was copied forward. Nothing walks the
//! entries, and the store never exceeds the capacity by more than a pack.
//!
//! Merge bounds the file count. Packs smaller than `F = G/8` sit in size
//! tiers of ratio `RATIO` from `TIER` up. When four packs in one tier are
//! adjacent in stamp order, a committer that takes the active generation's
//! lock without waiting merges them if the result fits the file size limit.
//! It names the merged pack for the newest input with fresh randomness,
//! renames it in and only then unlinks the inputs.
//!
//! Nothing is synced. A pack left short, torn or zero-filled by a power
//! loss fails its checks and is not read; a missing pack is a miss. Either
//! way the next build writes the entry again.
use super::hpack::{self, Key, Pack, Put};
use rustc_hash::FxHashMap;
use std::fs::{self, File};
use std::io;
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// The default capacity: sccache's default size.
pub(crate) const CAPACITY: u64 = 10 << 30;
/// The smallest tier's top.
const TIER: u64 = 1 << 20;
/// Each tier's top is `RATIO` times the one below.
const RATIO: u64 = 4;
/// How many adjacent packs of one tier a merge takes.
const MERGE: usize = 4;
const SUFFIX: &str = ".hpack";
const TMP: &str = "tmp";
/// A write under `tmp/` older than this was left by a process that died.
const ABANDONED: Duration = Duration::from_secs(60 * 60);
/// The serialized pack size at which to flush pending entries.
const HOLD: u64 = 64 << 20;

/// An entry's key: kind and name.
pub(crate) type Name = (u8, [u8; 32]);
/// An entry's key and its origin id.
type Keyed = (Name, [u8; 32]);

struct Listed {
    generation: u64,
    stamp: String,
    pack: Pack,
}

/// One pack directory as this process has read it, and what it has put but
/// not committed.
pub(crate) struct Packs {
    root: PathBuf,
    key: Key,
    capacity: u64,
    listed: bool,
    /// Packs of the active and the previous generation, newest first.
    packs: Vec<Listed>,
    pending: FxHashMap<Keyed, Arc<[u8]>>,
    /// Entries too large for a pack, available to live readers of this store.
    uncached: FxHashMap<Keyed, Arc<[u8]>>,
    /// The serialized size of `pending` alone.
    held: hpack::Size,
    /// The file limit observed for the current batch.
    max_pack_bytes: u64,
    /// Entries read from the previous generation, to copy forward.
    forward: FxHashMap<Keyed, hpack::Bytes>,
}

impl Packs {
    pub(crate) fn new(root: PathBuf, key: Key, capacity: u64) -> Self {
        Self {
            root,
            key,
            capacity,
            listed: false,
            packs: Vec::new(),
            pending: FxHashMap::default(),
            uncached: FxHashMap::default(),
            held: hpack::Size::default(),
            max_pack_bytes: u64::MAX,
            forward: FxHashMap::default(),
        }
    }

    /// List the packs again on the next lookup: another process may have
    /// committed, merged or flipped since this one last listed them.
    pub(crate) fn relist(&mut self) {
        self.listed = false;
    }

    /// The generations present, oldest first.
    fn generations(&self) -> io::Result<Vec<u64>> {
        let mut found = Vec::new();
        let Some(rows) = present(fs::read_dir(&self.root))? else {
            return Ok(found);
        };
        for row in rows {
            if let Some(generation) = row?
                .file_name()
                .to_str()
                .and_then(|name| name.strip_prefix('g'))
                .and_then(|n| n.parse::<u64>().ok())
            {
                found.push(generation);
            }
        }
        found.sort_unstable();
        Ok(found)
    }

    fn generation(&self, generation: u64) -> PathBuf {
        self.root.join(format!("g{generation}"))
    }

    /// The pack names in `generation`, oldest first.
    fn stamps(&self, generation: u64) -> io::Result<Vec<String>> {
        let mut stamps = Vec::new();
        let Some(rows) = present(fs::read_dir(self.generation(generation)))? else {
            return Ok(stamps);
        };
        for row in rows {
            if let Ok(name) = row?.file_name().into_string()
                && let Some(stamp) = name.strip_suffix(SUFFIX)
                && stamp.len() == 32
                && stamp.bytes().all(|b| b.is_ascii_hexdigit())
            {
                stamps.push(stamp.to_owned());
            }
        }
        stamps.sort_unstable();
        Ok(stamps)
    }

    /// Read the packs of the two newest generations, keeping those already
    /// read.
    fn list(&mut self) -> io::Result<()> {
        self.listed = true;
        let mut previous: FxHashMap<(u64, String), Pack> = self
            .packs
            .drain(..)
            .map(|listed| ((listed.generation, listed.stamp), listed.pack))
            .collect();
        let generations = self.generations()?;
        for &generation in generations.iter().rev().take(2) {
            for stamp in self.stamps(generation)?.into_iter().rev() {
                let pack = match previous.remove(&(generation, stamp.clone())) {
                    Some(pack) => Some(pack),
                    None => match hpack::open(&self.path(generation, &stamp)) {
                        Ok(file) => Pack::open(&file, &self.key)?,
                        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
                        Err(error) => return Err(error),
                    },
                };
                if let Some(pack) = pack {
                    self.packs.push(Listed {
                        generation,
                        stamp,
                        pack,
                    });
                }
            }
        }
        // A pack another process's flip or merge unlinked stays mapped and
        // readable while this directory is open here, after every listed
        // one: what a build has begun to read is never taken from it, and
        // what it reads is copied forward at its next commit.
        let mut unlinked: Vec<_> = previous.into_iter().collect();
        unlinked.sort_unstable_by(|a, b| b.0.cmp(&a.0));
        self.packs.extend(
            unlinked
                .into_iter()
                .map(|((generation, stamp), pack)| Listed {
                    generation,
                    stamp,
                    pack,
                }),
        );
        Ok(())
    }

    fn path(&self, generation: u64, stamp: &str) -> PathBuf {
        self.generation(generation).join(format!("{stamp}{SUFFIX}"))
    }

    /// The entry `name` of `origin`, newest first; one found only in the
    /// previous generation is copied forward at the next commit.
    fn lookup(&mut self, name: Name, origin: [u8; 32]) -> io::Result<Option<hpack::Bytes>> {
        if !self.listed {
            self.list()?;
        }
        let active = self.packs.first().map(|listed| listed.generation);
        for listed in &self.packs {
            if let Some(at) = listed.pack.find(name.0, &name.1, |id| *id == origin)
                && let Some(bytes) = listed.pack.entry(at)
            {
                if Some(listed.generation) != active {
                    self.forward.insert((name, origin), bytes.clone());
                }
                return Ok(Some(bytes));
            }
        }
        Ok(None)
    }

    /// The entry `name` of `origin`, put or committed; a miss lists the
    /// packs again to find another process's commits.
    pub(crate) fn get(&mut self, name: Name, origin: [u8; 32]) -> io::Result<Option<Entry>> {
        let key = (name, origin);
        if let Some(bytes) = self.uncached.get(&key).or_else(|| self.pending.get(&key)) {
            return Ok(Some(Entry::Pending(bytes.clone())));
        }
        if let Some(bytes) = self.lookup(name, origin)? {
            return Ok(Some(Entry::Packed(bytes)));
        }
        self.list()?;
        Ok(self.lookup(name, origin)?.map(Entry::Packed))
    }

    /// The names of every `kind` entry of `origin`, put or committed, each
    /// once.
    pub(crate) fn names(&mut self, kind: u8, origin: [u8; 32]) -> io::Result<Vec<[u8; 32]>> {
        self.list()?;
        let mut names: Vec<[u8; 32]> = self
            .pending
            .keys()
            .chain(self.uncached.keys())
            .filter(|((k, _), o)| *k == kind && *o == origin)
            .map(|((_, name), _)| *name)
            .collect();
        for listed in &self.packs {
            for at in 0..listed.pack.rows() {
                let row = listed.pack.row(at);
                if row.kind == kind && listed.pack.origin(at) == origin {
                    names.push(row.name);
                }
            }
        }
        names.sort_unstable();
        names.dedup();
        Ok(names)
    }

    /// Hold `bytes` as the entry `name` of `origin` until the next commit,
    /// in place of any entry of that name: the newest is the one read.
    pub(crate) fn put(&mut self, name: Name, origin: [u8; 32], bytes: Arc<[u8]>) -> io::Result<()> {
        if self.pending.is_empty() {
            self.max_pack_bytes = max_pack_bytes()?;
        }
        let len = bytes.len();
        let size = hpack::Size::single(len, &origin);
        let keyed = (name, origin);
        if size > self.max_pack_bytes {
            self.uncached.insert(keyed, bytes);
            return Ok(());
        }
        let replaced = self.pending.get(&keyed).map(|bytes| bytes.len());
        if !self
            .held
            .try_add(len, origin, replaced, HOLD.min(self.max_pack_bytes))
        {
            self.commit()?;
            if !self.held.try_add(len, origin, None, self.max_pack_bytes) {
                self.uncached.insert(keyed, bytes);
                return Ok(());
            }
        }
        self.uncached.remove(&keyed);
        self.pending.insert(keyed, bytes);
        if size > HOLD {
            self.commit()?;
        }
        Ok(())
    }

    /// Write pending entries and entries copied forward into bounded packs.
    pub(crate) fn commit(&mut self) -> io::Result<()> {
        if self.pending.is_empty() && self.forward.is_empty() {
            return Ok(());
        }
        let limit = max_pack_bytes()?;
        self.max_pack_bytes = limit;
        self.listed = false;
        let pending = self
            .pending
            .iter()
            .map(|(name, bytes)| (*name, Entry::Pending(bytes.clone())));
        let forward = self.forward.iter().filter_map(|(name, bytes)| {
            (!self.pending.contains_key(name)).then(|| (*name, Entry::Packed(bytes.clone())))
        });
        let mut batch = Vec::new();
        let mut oversized = Vec::new();
        let mut size = hpack::Size::default();
        for (name, bytes) in pending.chain(forward) {
            if self.uncached.contains_key(&name) {
                continue;
            }
            let origin = name.1;
            let len = bytes.len();
            if hpack::Size::single(len, &origin) > limit {
                if let Entry::Pending(bytes) = bytes {
                    oversized.push((name, bytes));
                }
                continue;
            }
            if !size.try_add(len, origin, None, limit) {
                self.publish(std::mem::take(&mut batch), limit)?;
                size = hpack::Size::default();
                assert!(size.try_add(len, origin, None, limit));
            }
            batch.push(put(name, bytes));
        }
        if !batch.is_empty() {
            self.publish(batch, limit)?;
        }
        self.uncached.extend(oversized);
        self.pending.clear();
        self.held = hpack::Size::default();
        self.forward.clear();
        Ok(())
    }

    /// Commit one pack to the active generation and collect or merge when due.
    fn publish(&self, entries: Vec<Put<Entry>>, max_pack_bytes: u64) -> io::Result<()> {
        make_dir(&self.root.join(TMP))?;
        let active = match self.generations()?.last() {
            Some(&active) => active,
            None => {
                make_dir(&self.generation(0))?;
                0
            }
        };
        let stamp = stamp(SystemTime::now())?;
        self.write(active, &stamp, entries)?;
        if self.allocated(active)? >= self.capacity / 2 {
            self.flip(active)
        } else {
            self.merge(active, max_pack_bytes)
        }
    }

    /// Write `entries` as the pack `stamp` of `generation`. A generation
    /// removed meanwhile drops the pack: the store is a cache.
    fn write(&self, generation: u64, stamp: &str, entries: Vec<Put<Entry>>) -> io::Result<()> {
        let staged = self.root.join(TMP).join(format!("{stamp}{SUFFIX}"));
        let written = (|| {
            let mut file = fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&staged)?;
            hpack::write(&mut file, &self.key, entries)?;
            fs::rename(&staged, self.path(generation, stamp))
        })();
        match written {
            Ok(()) => Ok(()),
            Err(error) => {
                let _ = fs::remove_file(&staged);
                match error.kind() {
                    io::ErrorKind::NotFound => Ok(()),
                    _ => Err(error),
                }
            }
        }
    }

    /// The bytes allocated to `generation`'s packs.
    fn allocated(&self, generation: u64) -> io::Result<u64> {
        let mut bytes = 0;
        for stamp in self.stamps(generation)? {
            if let Some(metadata) = present(fs::metadata(self.path(generation, &stamp)))? {
                bytes += metadata.blocks() * 512;
            }
        }
        Ok(bytes)
    }

    /// Start generation `active + 1` and remove every older one than
    /// `active`. Another process that started it first flipped instead.
    fn flip(&self, active: u64) -> io::Result<()> {
        match fs::DirBuilder::new()
            .mode(0o700)
            .create(self.generation(active + 1))
        {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => return Ok(()),
            Err(error) => return Err(error),
        }
        let tmp = self.root.join(TMP);
        for old in self.generations()?.into_iter().filter(|&g| g < active) {
            let dead = tmp.join(format!("dead-{}", stamp(SystemTime::now())?));
            match fs::rename(self.generation(old), &dead) {
                Ok(()) => fs::remove_dir_all(&dead)?,
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error),
            }
        }
        // Writes and removals a crashed process left.
        let now = SystemTime::now();
        for row in fs::read_dir(&tmp)? {
            let row = row?;
            if let Some(metadata) = present(row.metadata())?
                && metadata.modified()? + ABANDONED < now
            {
                let path = row.path();
                let _ = match metadata.is_dir() {
                    true => fs::remove_dir_all(path),
                    false => fs::remove_file(path),
                };
            }
        }
        Ok(())
    }

    /// Merge adjacent packs of one tier of `generation` while four are,
    /// under its lock, taken without waiting.
    fn merge(&self, generation: u64, max_pack_bytes: u64) -> io::Result<()> {
        let Some(directory) = present(File::open(self.generation(generation)))? else {
            return Ok(());
        };
        if let Err(error) = directory.try_lock() {
            return match error {
                fs::TryLockError::WouldBlock => Ok(()),
                fs::TryLockError::Error(error) => Err(error),
            };
        }
        let full = self.capacity / 16;
        loop {
            let mut sized = Vec::new();
            for stamp in self.stamps(generation)? {
                if let Some(metadata) = present(fs::metadata(self.path(generation, &stamp)))? {
                    sized.push((stamp, metadata.len()));
                }
            }
            let tiers = sized
                .iter()
                .map(|(_, len)| (*len < full).then(|| tier(*len)))
                .collect::<Vec<_>>();
            let Some(end) = (MERGE..=tiers.len()).rev().find(|&end| {
                let run = &tiers[end - MERGE..end];
                run[0].is_some()
                    && run.iter().all(|t| *t == run[0])
                    && (max_pack_bytes == u64::MAX
                        || hpack::merge_size_bound(
                            sized[end - MERGE..end].iter().map(|(_, len)| *len),
                        ) <= max_pack_bytes)
            }) else {
                return Ok(());
            };
            let inputs = &sized[end - MERGE..end];
            let mut packs = Vec::with_capacity(MERGE);
            for (stamp, _) in inputs {
                let pack = match hpack::open(&self.path(generation, stamp)) {
                    Ok(file) => Pack::open(&file, &self.key)?,
                    Err(error) if error.kind() == io::ErrorKind::NotFound => None,
                    Err(error) => return Err(error),
                };
                packs.extend(pack);
            }
            let mut entries = Vec::new();
            // Newest first, so a name's newest entry is the one kept.
            for pack in packs.iter().rev() {
                for at in 0..pack.rows() {
                    let row = pack.row(at);
                    if let Some(bytes) = pack.entry(at) {
                        entries.push(Put {
                            kind: row.kind,
                            name: row.name,
                            origin: pack.origin(at),
                            bytes: Entry::Packed(bytes),
                        });
                    }
                }
            }
            let newest = &inputs[MERGE - 1].0;
            let merged = format!("{}{}", &newest[..16], &stamp(SystemTime::now())?[16..]);
            self.write(generation, &merged, entries)?;
            for (stamp, _) in inputs {
                match fs::remove_file(self.path(generation, stamp)) {
                    Ok(()) => {}
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                    Err(error) => return Err(error),
                }
            }
        }
    }
}

fn max_pack_bytes() -> io::Result<u64> {
    let mut limit = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    // SAFETY: getrlimit receives a valid output pointer and a supported resource.
    if unsafe { libc::getrlimit(libc::RLIMIT_FSIZE, &mut limit) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(if limit.rlim_cur == libc::RLIM_INFINITY {
        u64::MAX
    } else {
        limit.rlim_cur.saturating_sub(1)
    })
}

/// An entry's bytes: held until the next commit, or in a pack.
#[derive(Clone)]
pub(crate) enum Entry {
    Pending(Arc<[u8]>),
    Packed(hpack::Bytes),
}

impl std::ops::Deref for Entry {
    type Target = [u8];
    fn deref(&self) -> &[u8] {
        match self {
            Self::Pending(bytes) => bytes,
            Self::Packed(bytes) => bytes.as_ref(),
        }
    }
}

impl AsRef<[u8]> for Entry {
    fn as_ref(&self) -> &[u8] {
        self
    }
}

fn put(((kind, name), origin): Keyed, bytes: Entry) -> Put<Entry> {
    Put {
        kind,
        name,
        origin,
        bytes,
    }
}

/// The tier of a pack `len` bytes long: 0 below `TIER`, then one per
/// factor of `RATIO`.
fn tier(len: u64) -> u32 {
    let mut tier = 0;
    let mut top = TIER;
    while len >= top {
        tier += 1;
        top = top.saturating_mul(RATIO);
    }
    tier
}

/// A pack's stamp at `now`: nanoseconds and 64 random bits, in hex.
fn stamp(now: SystemTime) -> io::Result<String> {
    let nanos = now
        .duration_since(UNIX_EPOCH)
        .map_err(io::Error::other)?
        .as_nanos() as u64;
    let mut random = [0; 8];
    ring::rand::SecureRandom::fill(&ring::rand::SystemRandom::new(), &mut random)
        .map_err(|_| io::Error::other("no random bytes for a pack stamp"))?;
    Ok(format!("{nanos:016x}{:016x}", u64::from_le_bytes(random)))
}

fn make_dir(path: &Path) -> io::Result<()> {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(path)
}

fn present<T>(result: io::Result<T>) -> io::Result<Option<T>> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

/// Restamp a rewritten pack's entry with its old check: `(pack, key, name,
/// origin, check)`.
#[cfg(any(test, feature = "native-test-fixtures"))]
pub(crate) type Restale = fn(&mut Vec<u8>, &hpack::Key, Name, [u8; 32], u64);

#[cfg(any(test, feature = "native-test-fixtures"))]
impl Packs {
    /// Rewrite the newest pack holding the entry `name` of `origin` with
    /// that entry's bytes replaced by what `change` makes of them, or
    /// dropped on `None`. With `stale` its row keeps the old check, as
    /// damage on disk would leave it; `restale` restamps such rows, and
    /// without it every row is checked anew. The pack replaces the old one by a
    /// rename, and every pack is read again. Whether the entry was found.
    pub(crate) fn rewrite(
        &mut self,
        name: Name,
        origin: [u8; 32],
        stale: bool,
        restale: Option<Restale>,
        change: impl FnOnce(&[u8]) -> Option<Vec<u8>>,
    ) -> io::Result<bool> {
        self.commit()?;
        self.list()?;
        let Some((listed, at)) = self.packs.iter().find_map(|listed| {
            let at = listed.pack.find(name.0, &name.1, |id| *id == origin)?;
            Some((listed, at))
        }) else {
            return Ok(false);
        };
        let path = self.path(listed.generation, &listed.stamp);
        // Rows whose bytes already fail their check keep it: a rewrite
        // would otherwise re-check earlier damage into a valid entry.
        let mut stale_rows: Vec<(Name, [u8; 32], u64)> = (0..listed.pack.rows())
            .filter(|&row| row != at && listed.pack.entry(row).is_none())
            .map(|row| {
                let found = listed.pack.row(row);
                (
                    (found.kind, found.name),
                    listed.pack.origin(row),
                    found.check,
                )
            })
            .collect();
        if stale {
            stale_rows.push((name, origin, listed.pack.row(at).check));
        }
        let mut change = Some(change);
        let mut entries = Vec::new();
        for row in 0..listed.pack.rows() {
            let bytes = listed.pack.raw(row);
            let bytes = match row == at {
                true => match (change.take().unwrap())(&bytes) {
                    Some(bytes) => bytes,
                    None => continue,
                },
                false => bytes,
            };
            entries.push(Put {
                kind: listed.pack.row(row).kind,
                name: listed.pack.row(row).name,
                origin: listed.pack.origin(row),
                bytes,
            });
        }
        let mut written = Vec::new();
        let staged = self.root.join(TMP).join("rewritten");
        let mut file = File::create(&staged)?;
        hpack::write(&mut file, &self.key, entries)?;
        if let Some(restale) = restale.filter(|_| !stale_rows.is_empty()) {
            written = fs::read(&staged)?;
            for (name, origin, check) in stale_rows {
                restale(&mut written, &self.key, name, origin, check);
            }
        }
        if !written.is_empty() {
            fs::write(&staged, written)?;
        }
        fs::rename(&staged, path)?;
        self.packs.clear();
        self.listed = false;
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(round: u64, at: u64, len: usize) -> (Name, Vec<u8>) {
        let mut name = [0; 32];
        name[..8].copy_from_slice(&round.to_be_bytes());
        name[8..16].copy_from_slice(&at.to_be_bytes());
        let bytes = (0..len)
            .map(|i| (round * 31 + at * 7 + i as u64) as u8)
            .collect();
        ((at as u8 % 6, name), bytes)
    }

    fn read(packs: &mut Packs, name: Name) -> Option<Vec<u8>> {
        packs
            .get(name, hpack::LOCAL)
            .unwrap()
            .map(|got| got.as_ref().to_vec())
    }

    fn put(packs: &mut Packs, (name, bytes): &(Name, Vec<u8>)) {
        packs
            .put(*name, hpack::LOCAL, Arc::from(bytes.as_slice()))
            .unwrap();
    }

    #[test]
    fn file_limit_bounds_flush_copy_forward_and_merge() {
        use std::os::unix::process::CommandExt;
        use std::process::Command;

        const CHILD_ROOT: &str = "HIRSEL_PACK_FILE_LIMIT_TEST_ROOT";
        const LIMIT: u64 = 1021;
        let Some(root) = std::env::var_os(CHILD_ROOT).map(PathBuf::from) else {
            let dir = tempfile::tempdir().unwrap();
            let module = module_path!().split_once("::").unwrap().1;
            let test = format!("{module}::file_limit_bounds_flush_copy_forward_and_merge");
            let mut child = Command::new(std::env::current_exe().unwrap());
            child.args(["--exact", &test]).env(CHILD_ROOT, dir.path());
            // SAFETY: setrlimit is async-signal-safe and changes only the child.
            unsafe {
                child.pre_exec(|| {
                    for (resource, bytes) in [(libc::RLIMIT_CORE, 0), (libc::RLIMIT_FSIZE, LIMIT)] {
                        let limit = libc::rlimit {
                            rlim_cur: bytes,
                            rlim_max: bytes,
                        };
                        if libc::setrlimit(resource, &limit) != 0 {
                            return Err(io::Error::last_os_error());
                        }
                    }
                    Ok(())
                });
            }
            let output = child.output().unwrap();
            let stdout = String::from_utf8_lossy(&output.stdout);
            assert!(
                output.status.success() && stdout.contains("1 passed"),
                "{}\n{stdout}\n{}",
                output.status,
                String::from_utf8_lossy(&output.stderr)
            );
            return;
        };
        let key = Key::of(&[7; 32]);
        let mut writer = Packs::new(root.clone(), key.clone(), CAPACITY);
        let entries: Vec<_> = (0..11).map(|at| sample(0, at, 250)).collect();
        for entry in &entries {
            put(&mut writer, entry);
        }
        assert!(writer.stamps(0).unwrap().len() >= MERGE, "puts flush early");
        writer.commit().unwrap();
        // A 752-byte payload makes a 1020-byte pack. One more byte needs
        // eight more bytes on disk because the payload is padded.
        let exact = sample(1, 0, 752);
        let oversized = sample(1, 1, 753);
        put(&mut writer, &exact);
        put(&mut writer, &oversized);
        writer.commit().unwrap();
        assert_eq!(read(&mut writer, oversized.0).as_ref(), Some(&oversized.1));

        let check_packs = |packs: &Packs, generation| {
            let stamps = packs.stamps(generation).unwrap();
            assert!(stamps.len() >= MERGE, "{stamps:?}");
            for stamp in stamps {
                let len = fs::metadata(packs.path(generation, &stamp)).unwrap().len();
                assert!(len < LIMIT, "{len} bytes");
            }
        };
        check_packs(&writer, 0);
        let mut reader = Packs::new(root.clone(), key.clone(), CAPACITY);
        assert_eq!(read(&mut reader, oversized.0), None);
        for (name, bytes) in entries.iter().chain(std::iter::once(&exact)) {
            assert_eq!(read(&mut reader, *name).as_ref(), Some(bytes));
        }

        writer.flip(0).unwrap();
        let seed = sample(2, 0, 1);
        put(&mut writer, &seed);
        writer.commit().unwrap();
        let mut copier = Packs::new(root.clone(), key.clone(), CAPACITY);
        for (name, bytes) in entries.iter().chain(std::iter::once(&exact)) {
            assert_eq!(read(&mut copier, *name).as_ref(), Some(bytes));
        }
        let fresh = sample(2, 1, 250);
        put(&mut copier, &fresh);
        copier.commit().unwrap();
        check_packs(&copier, 1);
        fs::remove_dir_all(copier.generation(0)).unwrap();
        let mut reader = Packs::new(root.clone(), key.clone(), CAPACITY);
        for (name, bytes) in entries.iter().chain([&exact, &fresh, &seed]) {
            assert_eq!(read(&mut reader, *name).as_ref(), Some(bytes));
        }

        let small_root = root.join("small");
        let mut small = Packs::new(small_root.clone(), key.clone(), CAPACITY);
        let entries: Vec<_> = (0..MERGE as u64).map(|at| sample(0, at, 1)).collect();
        for entry in &entries {
            put(&mut small, entry);
            small.commit().unwrap();
        }
        let stamps = small.stamps(0).unwrap();
        assert_eq!(stamps.len(), 1, "four small packs can merge");
        assert!(fs::metadata(small.path(0, &stamps[0])).unwrap().len() < LIMIT);
        let mut reader = Packs::new(small_root, key, CAPACITY);
        for (name, bytes) in entries {
            assert_eq!(read(&mut reader, name), Some(bytes));
        }
    }

    #[test]
    fn file_limit_size_checks_match_pack_layout() {
        let key = Key::of(&[8; 32]);
        let mut rows: Vec<_> = (0..34)
            .map(|at| (sample(0, at, at as usize % 9), [at as u8 % 3; 32]))
            .collect();
        let write_size = |rows: &[((Name, Vec<u8>), [u8; 32])]| {
            let entries = rows
                .iter()
                .map(|((name, bytes), origin)| Put {
                    kind: name.0,
                    name: name.1,
                    origin: *origin,
                    bytes,
                })
                .collect();
            let mut file = tempfile::tempfile().unwrap();
            hpack::write(&mut file, &key, entries).unwrap();
            file.metadata().unwrap().len()
        };
        let mut measured = hpack::Size::default();
        for (at, ((_, bytes), origin)) in rows.iter().enumerate() {
            let len = write_size(&rows[..=at]);
            assert_eq!(
                hpack::Size::single(bytes.len(), origin),
                write_size(&rows[at..=at]),
            );
            assert!(!measured.try_add(bytes.len(), *origin, None, len - 1));
            assert!(measured.try_add(bytes.len(), *origin, None, len));
        }
        let (first, rest) = rows.split_at(31);
        let lengths = std::iter::once(write_size(first)).chain(rest.chunks(1).map(write_size));
        let bound = hpack::merge_size_bound(lengths);
        assert!(bound >= write_size(&rows), "merged FANO grows at 32 rows");

        let old_len = rows[0].0.1.len();
        rows[0].0.1 = vec![0; 9];
        let len = write_size(&rows);
        assert!(!measured.try_add(9, rows[0].1, Some(old_len), len - 1));
        assert!(measured.try_add(9, rows[0].1, Some(old_len), len));
    }

    /// Commits of varied sizes, each by a fresh process, with a hot set read
    /// every round: no hot entry is ever lost across a merge or a flip, an
    /// entry nobody reads for two generations is collected, no tier below
    /// the full size keeps four adjacent packs, and the directory never
    /// holds more than the capacity and one pack. Oracles: the bytes put,
    /// and the collection and merge rules of the module documentation.
    #[test]
    fn hot_entries_survive_merges_and_flips_and_the_capacity_holds() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("store");
        let key = Key::of(&[3; 32]);
        let capacity = 24 << 20;
        let hot: Vec<_> = (0..16)
            .map(|at| sample(0, at, 4096 + at as usize))
            .collect();
        let mut first = Packs::new(root.clone(), key.clone(), capacity);
        for entry in &hot {
            put(&mut first, entry);
        }
        first.commit().unwrap();
        let cold = sample(1, 0, 100);
        let mut second = Packs::new(root.clone(), key.clone(), capacity);
        put(&mut second, &cold);
        second.commit().unwrap();
        let mut flips = 0;
        let mut last = 0;
        for round in 2..400u64 {
            let mut process = Packs::new(root.clone(), key.clone(), capacity);
            for (name, bytes) in &hot {
                assert_eq!(
                    read(&mut process, *name).as_ref(),
                    Some(bytes),
                    "round {round}"
                );
            }
            let fresh = sample(round, 0, 1000 + (round as usize * 7919) % 300_000);
            put(&mut process, &fresh);
            process.commit().unwrap();
            let generations = process.generations().unwrap();
            let active = *generations.last().unwrap();
            if active != last {
                flips += 1;
                last = active;
            }
            assert!(generations.len() <= 2, "round {round}: {generations:?}");
            let mut total = 0;
            for &generation in &generations {
                total += process.allocated(generation).unwrap();
                let tiers = process
                    .stamps(generation)
                    .unwrap()
                    .iter()
                    .map(|stamp| fs::metadata(process.path(generation, stamp)).unwrap().len())
                    .map(|len| (len < capacity / 16).then(|| tier(len)))
                    .collect::<Vec<_>>();
                if generation == active {
                    for run in tiers.windows(MERGE) {
                        assert!(
                            run[0].is_none() || run.iter().any(|t| *t != run[0]),
                            "round {round}: {tiers:?}"
                        );
                    }
                }
            }
            // Every pack here is smaller than 512 KiB.
            assert!(total <= capacity + (512 << 10), "round {round}: {total}");
            if flips >= 2 {
                let mut late = Packs::new(root.clone(), key.clone(), capacity);
                assert_eq!(
                    read(&mut late, cold.0),
                    None,
                    "round {round}: cold survived"
                );
            }
        }
        assert!(flips >= 2, "the law flips at least twice: {flips}");
    }

    /// A build that has begun reading a generation keeps reading it after
    /// another process's flips unlink it, and copies forward what it read:
    /// a std side's later parts never vanish mid-link (the `.std-lock` pin
    /// this replaces). Oracle: the bytes put; the second flip removes `g0`
    /// by the module documentation's rule.
    #[test]
    fn a_reader_keeps_a_generation_another_process_flips_away() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("store");
        let key = Key::of(&[5; 32]);
        let capacity = 64 << 10;
        let (early, late) = (sample(0, 1, 100), sample(0, 2, 100));
        let mut writer = Packs::new(root.clone(), key.clone(), capacity);
        put(&mut writer, &early);
        put(&mut writer, &late);
        writer.commit().unwrap();
        let mut build = Packs::new(root.clone(), key.clone(), capacity);
        assert_eq!(read(&mut build, early.0), Some(early.1.clone()));
        for round in 1..=2 {
            let mut other = Packs::new(root.clone(), key.clone(), capacity);
            put(&mut other, &sample(round, 0, 40 << 10));
            other.commit().unwrap();
        }
        assert!(!root.join("g0").exists(), "two flips remove g0");
        // A miss lists the directory again, without g0.
        assert_eq!(read(&mut build, sample(9, 9, 1).0), None);
        assert_eq!(read(&mut build, late.0), Some(late.1.clone()));
        assert_eq!(read(&mut build, early.0), Some(early.1));
        build.commit().unwrap();
        let mut next = Packs::new(root, key, capacity);
        assert_eq!(read(&mut next, late.0), Some(late.1));
    }
}
