//! A pack directory of `.hpack` packs (`hpack`).
//!
//! A product publishes each commit as the next generation of content-named
//! packs. It retains every generation and reads them newest first.
//!
//! A cache has the following layout.
//! ```text
//! <root>/g<N>/<stamp>.hpack    the active generation
//! <root>/g<N-1>/<stamp>.hpack  the previous generation
//! <root>/rev                   monotonic write revision counter for mutable keys
//! <root>/tmp/                  packs being written, and generations being removed
//! ```
//!
//! A stamp is the write's time in nanoseconds and 64 random bits, in fixed
//! width hex, so stamps order packs by age. A process holds what it puts
//! and commits packs under `tmp/` before renaming them into the active
//! generation. It commits early to keep batches within `HOLD` and the
//! process's file size limit. An entry that cannot fit a pack stays in
//! memory for the live store. A read lists both generations under each
//! generation's shared lock and probes packs newest first; an entry found
//! only in the previous generation is copied forward into the active one at
//! the process's next commit.
//!
//! Mutable cache entries (`put_mutable`) carry a store-local logical write
//! revision (`hpack::REVISED`) allocated under `<root>/rev`. Readers take
//! the highest revision across live packs, merges keep the highest revision
//! per key, and mutable carries are revalidated under `<root>/rev` at
//! publication so a stale carry never resurrects an overwritten or evicted
//! value. Atomic pairs (`put_pair`, `get_paired`, e.g. body `IR` and `HEAD`)
//! are always written and copied forward together so a pack split or
//! generation flip never orphans a primary entry.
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
use rustc_hash::{FxHashMap, FxHashSet};
use std::fs::{self, File};
use std::io;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

mod product;
pub(super) mod repro;
mod revision;
pub(crate) mod settle;
mod sizes;
#[cfg(test)]
use revision::REV;
use revision::{QueuedWrite, find_in_packs};
use sizes::tier;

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

impl Listed {
    fn get_revised(&self, name: Name, origin: [u8; 32]) -> Option<(Option<u64>, hpack::Bytes)> {
        self.pack
            .entry_revised(self.pack.find(name.0, &name.1, |id| *id == origin)?)
    }

    fn has_entry(&self, name: Name, origin: [u8; 32]) -> bool {
        self.pack
            .find(name.0, &name.1, |id| *id == origin)
            .is_some()
    }
}

struct Pending {
    bytes: Arc<[u8]>,
    mutable: bool,
}

impl Pending {
    fn stored_len(&self) -> usize {
        self.bytes.len()
            + if self.mutable {
                hpack::REVISION_BYTES
            } else {
                0
            }
    }
}

struct Forwarded {
    bytes: hpack::Bytes,
    revision: Option<u64>,
}

/// One pack directory as this process has read it, and what it has put but
/// not committed.
pub(crate) struct Packs {
    root: PathBuf,
    key: Key,
    capacity: Option<u64>,
    listed: bool,
    active: Option<u64>,
    /// Packs of the active and the previous generation, newest first, then
    /// the packs another process unlinked since this one listed them.
    packs: Vec<Listed>,
    /// How many of `packs` the last listing found.
    visible: usize,
    /// Names this key refused. A stamp names one file: none is opened twice.
    refused: FxHashSet<(u64, String)>,
    pending: FxHashMap<Keyed, Pending>,
    /// Entries too large for a pack, available to live readers of this store.
    uncached: FxHashMap<Keyed, Arc<[u8]>>,
    /// The serialized size of `pending` alone.
    held: hpack::Size,
    /// The file limit observed for the current batch.
    max_pack_bytes: u64,
    /// Entries read from the previous generation, to copy forward.
    forward: FxHashMap<Keyed, Forwarded>,
    /// Atomic primary -> companion pairs (e.g. body HEAD -> IR) that must never
    /// be split across packs or generations.
    pairs: FxHashMap<Keyed, Keyed>,
    /// The size of each listed pack of the newest two generations.
    sizes: FxHashMap<(u64, String), sizes::Size>,
}

impl Packs {
    pub(crate) fn new(root: PathBuf, key: Key, capacity: u64) -> Self {
        Self::with_capacity(root, key, Some(capacity))
    }

    pub(crate) fn product(root: PathBuf) -> Self {
        Self::with_capacity(root, Key::product(), None)
    }

    fn with_capacity(root: PathBuf, key: Key, capacity: Option<u64>) -> Self {
        Self {
            root,
            key,
            capacity,
            listed: false,
            active: None,
            packs: Vec::new(),
            visible: 0,
            refused: FxHashSet::default(),
            pending: FxHashMap::default(),
            uncached: FxHashMap::default(),
            held: hpack::Size::default(),
            max_pack_bytes: u64::MAX,
            forward: FxHashMap::default(),
            pairs: FxHashMap::default(),
            sizes: FxHashMap::default(),
        }
    }

    /// List the packs again on the next lookup: another process may have
    /// committed, merged or flipped since this one last listed them.
    pub(crate) fn relist(&mut self) {
        self.listed = false;
    }

    /// The generations present, oldest first.
    pub(super) fn generations(&self) -> io::Result<Vec<u64>> {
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
            {
                let width = if self.capacity.is_some() { 32 } else { 64 };
                if stamp.len() != width || !stamp.bytes().all(|b| b.is_ascii_hexdigit()) {
                    if self.capacity.is_none() {
                        return Err(io::Error::new(
                            io::ErrorKind::InvalidData,
                            format!("unsupported product pack name {name}"),
                        ));
                    }
                    continue;
                }
                stamps.push(stamp.to_owned());
            }
        }
        stamps.sort_unstable();
        Ok(stamps)
    }

    fn list(&mut self) -> io::Result<()> {
        self.list_packs(false).map(|_| ())
    }

    /// Read the packs of the two newest generations, keeping those already
    /// read. A product retains every generation.
    fn list_packs(&mut self, current: bool) -> io::Result<usize> {
        self.listed = false;
        let mut previous: FxHashMap<(u64, String), Pack> = self
            .packs
            .drain(..)
            .map(|listed| ((listed.generation, listed.stamp), listed.pack))
            .collect();
        let refused = std::mem::take(&mut self.refused);
        let generations = self.generations()?;
        self.active = generations.last().copied();
        let visible = if self.capacity.is_some() {
            2
        } else {
            generations.len()
        };
        for &generation in generations.iter().rev().take(visible) {
            // A merge installs a new name before unlinking the inputs. Every
            // bounded-cache listing takes the shared generation lock so readers
            // never observe a half-merged generation missing unlinked inputs.
            let _guard = if current || self.capacity.is_some() {
                let Some(directory) = present(File::open(self.generation(generation)))? else {
                    continue;
                };
                directory.lock_shared()?;
                Some(directory)
            } else {
                None
            };
            for stamp in self.stamps(generation)?.into_iter().rev() {
                let name = (generation, stamp);
                let pack = match previous.remove(&name) {
                    Some(pack) => Some(pack),
                    None if refused.contains(&name) => None,
                    None => self.open(generation, &name.1)?,
                };
                match pack {
                    Some(pack) => self.packs.push(Listed {
                        generation,
                        stamp: name.1,
                        pack,
                    }),
                    None => _ = self.refused.insert(name),
                }
            }
        }
        // A pack another process's flip or merge unlinked stays mapped and
        // readable while this directory is open here, after every listed
        // one: what a build has begun to read is never taken from it, and
        // what it reads is copied forward at its next commit.
        let visible = self.packs.len();
        self.visible = visible;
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
        self.listed = true;
        Ok(visible)
    }

    fn path(&self, generation: u64, stamp: &str) -> PathBuf {
        self.generation(generation).join(format!("{stamp}{SUFFIX}"))
    }

    /// The pack `stamp` of `generation`, if it is there and this key's.
    fn open(&self, generation: u64, stamp: &str) -> io::Result<Option<Pack>> {
        let path = self.path(generation, stamp);
        match hpack::open(&path) {
            Ok(file) => Pack::open(&file, &path, &self.key),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// The entry `name` of `origin`, newest first (or highest local logical
    /// write revision for mutable entries); one found only in the previous
    /// generation is copied forward at the next commit.
    fn lookup(&mut self, name: Name, origin: [u8; 32]) -> io::Result<Option<hpack::Bytes>> {
        if !self.listed {
            self.list()?;
        }
        let Some((revision, generation, bytes)) = find_in_packs(&self.packs, name, origin) else {
            return Ok(None);
        };
        if self.capacity.is_some() && Some(generation) != self.active {
            self.forward.insert(
                (name, origin),
                Forwarded {
                    bytes: bytes.clone(),
                    revision,
                },
            );
        }
        Ok(Some(bytes))
    }

    /// Look up `primary` and, if it would be copied forward from an older
    /// generation, only copy it forward together with its `companion` entry
    /// (e.g. body `HEAD` paired with `IR`) so a generation flip can never
    /// orphan `primary` without `companion`.
    fn lookup_paired(
        &mut self,
        primary: Name,
        companion: Name,
        origin: [u8; 32],
    ) -> io::Result<Option<hpack::Bytes>> {
        if !self.listed {
            self.list()?;
        }
        let Some((revision, generation, bytes)) = find_in_packs(&self.packs, primary, origin)
        else {
            return Ok(None);
        };
        if self.capacity.is_some() && Some(generation) != self.active {
            if let Some((comp_rev, comp_gen, comp_bytes)) =
                find_in_packs(&self.packs, companion, origin)
            {
                let prim_key = (primary, origin);
                let comp_key = (companion, origin);
                self.forward.insert(
                    prim_key,
                    Forwarded {
                        bytes: bytes.clone(),
                        revision,
                    },
                );
                if Some(comp_gen) != self.active {
                    self.forward.insert(
                        comp_key,
                        Forwarded {
                            bytes: comp_bytes,
                            revision: comp_rev,
                        },
                    );
                    self.pairs.insert(prim_key, comp_key);
                }
            }
        }
        Ok(Some(bytes))
    }

    /// The entry `name` of `origin`, put or committed; a miss lists the
    /// packs again to find another process's commits.
    pub(crate) fn get(&mut self, name: Name, origin: [u8; 32]) -> io::Result<Option<Entry>> {
        let key = (name, origin);
        if let Some(bytes) = self
            .uncached
            .get(&key)
            .or_else(|| self.pending.get(&key).map(|entry| &entry.bytes))
        {
            return Ok(Some(Entry::Pending(bytes.clone())));
        }
        if let Some(bytes) = self.lookup(name, origin)? {
            return Ok(Some(Entry::Packed(bytes)));
        }
        self.list()?;
        Ok(self.lookup(name, origin)?.map(Entry::Packed))
    }

    /// Read `primary` paired with `companion` (such as a body's `HEAD` and
    /// `IR`), ensuring copy-forward never promotes `primary` without
    /// `companion`.
    pub(crate) fn get_paired(
        &mut self,
        primary: Name,
        companion: Name,
        origin: [u8; 32],
    ) -> io::Result<Option<Entry>> {
        let key = (primary, origin);
        if let Some(bytes) = self
            .uncached
            .get(&key)
            .or_else(|| self.pending.get(&key).map(|entry| &entry.bytes))
        {
            return Ok(Some(Entry::Pending(bytes.clone())));
        }
        if let Some(bytes) = self.lookup_paired(primary, companion, origin)? {
            return Ok(Some(Entry::Packed(bytes)));
        }
        self.list()?;
        Ok(self
            .lookup_paired(primary, companion, origin)?
            .map(Entry::Packed))
    }

    /// Whether the entry `name` of `origin` is present in memory or in any
    /// pack index (without reading or checksumming its payload bytes).
    pub(crate) fn has_entry(&mut self, name: Name, origin: [u8; 32]) -> io::Result<bool> {
        let key = (name, origin);
        if self.uncached.contains_key(&key) || self.pending.contains_key(&key) {
            return Ok(true);
        }
        if !self.listed {
            self.list()?;
        }
        if self
            .packs
            .iter()
            .any(|listed| listed.has_entry(name, origin))
        {
            return Ok(true);
        }
        self.list()?;
        Ok(self
            .packs
            .iter()
            .any(|listed| listed.has_entry(name, origin)))
    }

    /// Read a mutable entry from the current inventory, including writes that
    /// became visible while this process held an older pack open.
    pub(crate) fn get_current(
        &mut self,
        name: Name,
        origin: [u8; 32],
    ) -> io::Result<Option<Entry>> {
        let key = (name, origin);
        if let Some(bytes) = self
            .uncached
            .get(&key)
            .or_else(|| self.pending.get(&key).map(|entry| &entry.bytes))
        {
            return Ok(Some(Entry::Pending(bytes.clone())));
        }
        let count = self.list_packs(true)?;
        let Some((revision, generation, bytes)) = find_in_packs(&self.packs[..count], name, origin)
        else {
            return Ok(None);
        };
        if self.capacity.is_some() && Some(generation) != self.active {
            self.forward.insert(
                key,
                Forwarded {
                    bytes: bytes.clone(),
                    revision,
                },
            );
        }
        Ok(Some(Entry::Packed(bytes)))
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

    /// Hold `bytes` as the immutable entry `name` of `origin` until the next
    /// commit, in place of any entry of that name.
    pub(crate) fn put(&mut self, name: Name, origin: [u8; 32], bytes: Arc<[u8]>) -> io::Result<()> {
        self.put_with(name, origin, bytes, false)
    }

    /// Hold `bytes` as the mutable entry `name` of `origin` until the next
    /// commit. In a bounded cache, publication assigns a store-local logical
    /// write revision so copy-forward and merge preserve logical write order.
    pub(crate) fn put_mutable(
        &mut self,
        name: Name,
        origin: [u8; 32],
        bytes: Arc<[u8]>,
    ) -> io::Result<()> {
        self.put_with(name, origin, bytes, true)
    }

    fn put_with(
        &mut self,
        name: Name,
        origin: [u8; 32],
        bytes: Arc<[u8]>,
        mutable: bool,
    ) -> io::Result<()> {
        let keyed = (name, origin);
        if self.capacity.is_none() {
            self.pending.insert(
                keyed,
                Pending {
                    bytes,
                    mutable: false,
                },
            );
            return Ok(());
        }
        if self.pending.is_empty() {
            self.max_pack_bytes = max_pack_bytes()?;
        }
        let pending = Pending { bytes, mutable };
        let stored_len = pending.stored_len();
        let size = hpack::Size::single(stored_len, &origin);
        if size > self.max_pack_bytes {
            if self.pending.contains_key(&keyed) {
                self.commit()?;
            }
            self.uncached.insert(keyed, pending.bytes);
            return Ok(());
        }
        let replaced = self.pending.get(&keyed).map(Pending::stored_len);
        if !self
            .held
            .try_add(stored_len, origin, replaced, HOLD.min(self.max_pack_bytes))
        {
            self.commit()?;
            if !self
                .held
                .try_add(stored_len, origin, None, self.max_pack_bytes)
            {
                self.uncached.insert(keyed, pending.bytes);
                return Ok(());
            }
        }
        self.uncached.remove(&keyed);
        self.pending.insert(keyed, pending);
        if size > HOLD {
            self.commit()?;
        }
        Ok(())
    }

    /// Hold `companion` and `primary` as an atomic pair (e.g. body `IR` and
    /// `HEAD`) so they are always published into the same pack or both kept
    /// uncached in memory.
    pub(crate) fn put_pair(
        &mut self,
        origin: [u8; 32],
        companion: (Name, Arc<[u8]>, bool),
        primary: (Name, Arc<[u8]>, bool),
    ) -> io::Result<()> {
        let (comp_name, comp_bytes, comp_mutable) = companion;
        let (prim_name, prim_bytes, prim_mutable) = primary;
        let comp_key = (comp_name, origin);
        let prim_key = (prim_name, origin);
        if self.capacity.is_none() {
            self.pending.insert(
                comp_key,
                Pending {
                    bytes: comp_bytes,
                    mutable: false,
                },
            );
            self.pending.insert(
                prim_key,
                Pending {
                    bytes: prim_bytes,
                    mutable: false,
                },
            );
            return Ok(());
        }
        if self.pending.is_empty() {
            self.max_pack_bytes = max_pack_bytes()?;
        }
        let comp = Pending {
            bytes: comp_bytes,
            mutable: comp_mutable,
        };
        let prim = Pending {
            bytes: prim_bytes,
            mutable: prim_mutable,
        };
        let comp_len = comp.stored_len();
        let prim_len = prim.stored_len();
        let mut pair_size = hpack::Size::default();
        let fits_alone = pair_size.try_add(comp_len, origin, None, self.max_pack_bytes)
            && pair_size.try_add(prim_len, origin, None, self.max_pack_bytes);
        if !fits_alone {
            if self.pending.contains_key(&comp_key) || self.pending.contains_key(&prim_key) {
                self.commit()?;
            }
            self.uncached.insert(comp_key, comp.bytes);
            self.uncached.insert(prim_key, prim.bytes);
            return Ok(());
        }
        let mut trial = self.held.clone();
        let comp_replaced = self.pending.get(&comp_key).map(Pending::stored_len);
        let prim_replaced = self.pending.get(&prim_key).map(Pending::stored_len);
        let batch_limit = HOLD.min(self.max_pack_bytes);
        let fits_held = trial.try_add(comp_len, origin, comp_replaced, batch_limit)
            && trial.try_add(prim_len, origin, prim_replaced, batch_limit);
        if !fits_held {
            self.commit()?;
            trial = self.held.clone();
            if !(trial.try_add(comp_len, origin, None, self.max_pack_bytes)
                && trial.try_add(prim_len, origin, None, self.max_pack_bytes))
            {
                self.uncached.insert(comp_key, comp.bytes);
                self.uncached.insert(prim_key, prim.bytes);
                return Ok(());
            }
        }
        self.held = trial;
        self.uncached.remove(&comp_key);
        self.uncached.remove(&prim_key);
        self.pending.insert(comp_key, comp);
        self.pending.insert(prim_key, prim);
        self.pairs.insert(prim_key, comp_key);
        let mut hold_check = hpack::Size::default();
        if !(hold_check.try_add(comp_len, origin, None, HOLD)
            && hold_check.try_add(prim_len, origin, None, HOLD))
        {
            self.commit()?;
        }
        Ok(())
    }

    /// Write pending entries and entries copied forward into bounded packs.
    pub(crate) fn commit(&mut self) -> io::Result<()> {
        if self.pending.is_empty() && self.forward.is_empty() {
            return Ok(());
        }
        let Some(capacity) = self.capacity else {
            return self.commit_product();
        };
        #[cfg(any(test, feature = "native-test-fixtures"))]
        self.publish_rendezvous();
        let limit = max_pack_bytes()?;
        self.max_pack_bytes = limit;
        self.listed = false;
        let mut items: Vec<QueuedWrite> =
            Vec::with_capacity(self.pending.len() + self.forward.len());
        for (&key, entry) in &self.pending {
            if !self.uncached.contains_key(&key) {
                items.push(QueuedWrite::New {
                    key,
                    bytes: entry.bytes.clone(),
                    mutable: entry.mutable,
                    revision: None,
                });
            }
        }
        for (&key, entry) in &self.forward {
            if !self.pending.contains_key(&key) && !self.uncached.contains_key(&key) {
                items.push(QueuedWrite::Carry {
                    key,
                    bytes: entry.bytes.clone(),
                    revision: entry.revision,
                });
            }
        }
        let has_mutable_new = items
            .iter()
            .any(|item| matches!(item, QueuedWrite::New { mutable: true, .. }));
        let has_mutable_carry = items.iter().any(|item| {
            matches!(
                item,
                QueuedWrite::Carry {
                    revision: Some(_),
                    ..
                }
            )
        });

        let mut rev_lock = if has_mutable_new || has_mutable_carry {
            make_dir(&self.root.join(TMP))?;
            let mut file = self.lock_revision()?;
            if has_mutable_carry {
                self.revalidate_mutable_carries(&mut items)?;
            }
            if has_mutable_new {
                let next_rev = self.next_revision(&mut file)?;
                for item in &mut items {
                    if let QueuedWrite::New {
                        mutable: true,
                        revision,
                        ..
                    } = item
                    {
                        *revision = Some(next_rev);
                    }
                }
            }
            Some(file)
        } else {
            None
        };

        // Group atomic pairs (e.g. body IR + HEAD) so a pack split never
        // publishes a primary without its companion.
        let mut by_key: FxHashMap<Keyed, QueuedWrite> =
            items.into_iter().map(|item| (item.key(), item)).collect();
        let mut units: Vec<Vec<QueuedWrite>> = Vec::with_capacity(by_key.len());
        for (&primary, &companion) in &self.pairs {
            if by_key.contains_key(&primary) && by_key.contains_key(&companion) {
                let comp = by_key.remove(&companion).unwrap();
                let prim = by_key.remove(&primary).unwrap();
                units.push(vec![comp, prim]);
            }
        }
        for (_, item) in by_key {
            units.push(vec![item]);
        }

        let mut batch: Vec<Put<Entry>> = Vec::new();
        let mut oversized: Vec<(Keyed, Arc<[u8]>)> = Vec::new();
        let mut size = hpack::Size::default();
        let mut published_active = None;
        let mut written_bytes = 0u64;

        for unit in units {
            let mut single = hpack::Size::default();
            let fits_alone = unit
                .iter()
                .all(|item| single.try_add(item.stored_len(), item.key().1, None, limit));
            if !fits_alone {
                for item in unit {
                    if let QueuedWrite::New { key, bytes, .. } = item {
                        oversized.push((key, bytes));
                    }
                }
                continue;
            }
            let mut trial = size.clone();
            let fits_batch = unit
                .iter()
                .all(|item| trial.try_add(item.stored_len(), item.key().1, None, limit));
            if !fits_batch {
                if !batch.is_empty() {
                    let (active, bytes) = self.publish_pack(std::mem::take(&mut batch))?;
                    published_active = Some(active);
                    written_bytes = written_bytes.saturating_add(bytes);
                }
                size = hpack::Size::default();
                for item in &unit {
                    assert!(size.try_add(item.stored_len(), item.key().1, None, limit));
                }
            } else {
                size = trial;
            }
            for item in unit {
                batch.push(item.into_put());
            }
        }
        if !batch.is_empty() {
            let (active, bytes) = self.publish_pack(batch)?;
            published_active = Some(active);
            written_bytes = written_bytes.saturating_add(bytes);
        }
        // Release the revision lock before collection/merge so lock ordering is
        // strictly `rev -> g<N>` and merge never contends with mutable commits.
        drop(rev_lock.take());
        if let Some(active) = published_active {
            if self.allocated(active)? >= capacity / 2 {
                self.flip(active)?;
            } else {
                self.merge(active, limit, capacity)?;
            }
        }
        self.uncached.extend(oversized);
        self.pending.clear();
        self.held = hpack::Size::default();
        self.forward.clear();
        self.pairs.clear();
        self.account_pack(written_bytes)?;
        Ok(())
    }

    /// Write one pack to the active generation and return that generation and
    /// the pack's allocated bytes.
    fn publish_pack(&self, entries: Vec<Put<Entry>>) -> io::Result<(u64, u64)> {
        make_dir(&self.root.join(TMP))?;
        let active = match self.generations()?.last() {
            Some(&active) => active,
            None => {
                make_dir(&self.generation(0))?;
                0
            }
        };
        let stamp = stamp(SystemTime::now())?;
        let allocated = self.write(active, &stamp, entries)?;
        Ok((active, allocated))
    }

    /// Write `entries` as the pack `stamp` of `generation`, returning its
    /// allocated bytes. A generation removed meanwhile drops the pack: the
    /// store is a cache.
    fn write(&self, generation: u64, stamp: &str, entries: Vec<Put<Entry>>) -> io::Result<u64> {
        let staged = self.root.join(TMP).join(format!("{stamp}{SUFFIX}"));
        let written: io::Result<u64> = (|| {
            let allocated = {
                let mut file = fs::File::create_new(&staged)?;
                super::commit_work::write_pack(&mut file, &self.key, entries)?;
                hirsel_host_tools::drop_page_cache(&file);
                std::os::unix::fs::MetadataExt::blocks(&file.metadata()?) * 512
            };
            #[expect(clippy::disallowed_methods, reason = "checksummed cache pack")]
            fs::rename(&staged, self.path(generation, stamp))?;
            Ok(allocated)
        })();
        match written {
            Ok(allocated) => Ok(allocated),
            Err(error) => {
                let _ = fs::remove_file(&staged);
                match error.kind() {
                    io::ErrorKind::NotFound => Ok(0),
                    _ => Err(error),
                }
            }
        }
    }

    /// Start generation `active + 1` and remove every older one than
    /// `active`. Another process that started it first flipped instead.
    pub(super) fn flip(&self, active: u64) -> io::Result<()> {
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
            #[expect(clippy::disallowed_methods, reason = "retires a name before removal")]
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

fn put(((kind, name), origin): Keyed, bytes: Entry, revision: Option<u64>) -> Put<Entry> {
    Put {
        kind,
        name,
        origin,
        revision,
        bytes,
    }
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

#[cfg(any(test, feature = "native-test-fixtures"))]
pub(crate) use revision::Restale;

#[path = "pack_usage.rs"]
mod usage;

#[cfg(test)]
mod tests;
