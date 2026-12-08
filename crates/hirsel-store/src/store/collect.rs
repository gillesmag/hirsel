//! The content stores' layout.
//!
//! A content store (`Store::cas`) keeps its records, blobs and std sides as
//! entries of its packs (`packs`), and what it received from a depot under
//! the builder's origin (`remote`). A std side is a namespace of those
//! packs: its entries carry the side's origin.
//! The packs bound themselves: collection is their generation flip, which
//! keeps what builds read and drops what no build read for a generation, so
//! nothing walks the store. A build that has begun reading a side keeps its
//! packs mapped through any flip (`packs`), and copies forward what it read.
//! Linked executables are never stored: `links/` beside the packs holds a
//! bounded set of link slots (`native_debug::detached::slots`).
use super::{Store, hpack, packs};
use hirsel_core_ids::ContentHash;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

#[path = "collect_passes.rs"]
mod passes;
#[path = "collect_reports.rs"]
mod reports;
pub use reports::{TestReport, gc_test_reports};
#[path = "collect_trim.rs"]
mod trim;
pub use passes::Passes;
pub use trim::usage;
#[cfg(test)]
pub(crate) use trim::with_test_capacity;
use trim::{allocated, bytes};
pub use trim::{commit_entry, hold_slab_dir, lock_gc, pack_capacity, record_bytes, sweep_slab};

/// Link slots (`native_debug::detached::slots`): linked images, which are
/// not entries of the store.
pub const LINKS: &str = "links";
/// Default whole-store capacity when `store_capacity_bytes` is unset: twice
/// the pack capacity (`20 GiB`), so packs (`10 GiB`) leave room for package
/// images, library products and slab hosts.
pub const DEFAULT_CAPACITY: u64 = packs::CAPACITY * 2;
pub fn capacity() -> io::Result<u64> {
    #[cfg(test)]
    if let Some(cap) = trim::test_capacity() {
        return Ok(cap);
    }
    Ok(hirsel_config_schema::user_config::load()
        .map_err(io::Error::other)?
        .and_then(|c| c.store_capacity_bytes)
        .unwrap_or(DEFAULT_CAPACITY))
}
/// The bytes of package images (and, outside the store, of guest archives)
/// `gc` keeps when the user configuration sets no `image_capacity_bytes`. An
/// evicted image costs only a later check.
pub const IMAGE_CAPACITY: u64 = 10 << 30;
pub fn image_capacity() -> io::Result<u64> {
    Ok(hirsel_config_schema::user_config::load()
        .map_err(io::Error::other)?
        .and_then(|c| c.image_capacity_bytes)
        .unwrap_or(IMAGE_CAPACITY))
}
pub use hirsel_config_schema::user_config::compiler_store as user;
impl Store {
    /// The content store at `root`.
    pub fn cas(root: &Path) -> io::Result<Self> {
        Self::open(root, super::Trust::Cache)
    }

    /// A bounded artifact store in the content-store layout, made to be
    /// copied or installed: its packs are a product's (`Trust::Product`).
    pub fn cas_artifact(root: &Path) -> io::Result<Self> {
        Self::open(root, super::Trust::Product)
    }

    /// The std side under `key`: this store's packs, its entries under the
    /// side's own origin.
    pub fn side(&self, key: ContentHash) -> Self {
        let mut side = self.clone();
        side.origin =
            ContentHash::of_parts("hirsel.store-side.v1", [&self.origin[..], &key.0[..]]).0;
        side
    }
}

#[derive(Default, serde::Serialize)]
pub struct Usage {
    pub entries: u64,
    pub bytes: u64,
}

#[derive(Default, serde::Serialize)]
pub struct Generation {
    pub packs: usize,
    pub allocated_bytes: u64,
    pub by_kind: std::collections::BTreeMap<String, Usage>,
    pub by_origin: std::collections::BTreeMap<String, Usage>,
}

#[derive(serde::Serialize)]
pub struct Stats {
    /// What `gc` brings the whole store under (`store_capacity_bytes`).
    pub capacity: u64,
    /// The allocated bytes of everything under the store's root.
    pub allocated_bytes: u64,
    pub pack_count: usize,
    pub generations: std::collections::BTreeMap<u64, Generation>,
    /// What a killed `clean` left to delete; the next `clean` removes it.
    pub trash_bytes: u64,
    /// The package images `gc` keeps within `image_capacity`.
    pub image_capacity: u64,
    /// The package images under `images`, one entry per image, in
    /// allocated bytes.
    pub images: Usage,
    /// The checked library products under `products`, one entry per product.
    pub products: Usage,
    /// The slab hosts under `slab`, one entry per host.
    pub slab: Usage,
}

pub fn stats(root: &Path) -> io::Result<Stats> {
    let capacity = capacity()?;
    let trash_bytes = bytes(&beside(root, TRASH)?)?;
    let image_capacity = image_capacity()?;
    let allocated_bytes = allocated(root)?;
    let [images, products, slab] = Kind::ALL.map(|kind| {
        entries(root, kind).map(|entries| {
            entries
                .into_iter()
                .fold(Usage::default(), |usage, (_, _, bytes)| Usage {
                    entries: usage.entries + 1,
                    bytes: usage.bytes + bytes,
                })
        })
    });
    let (images, products, slab) = (images?, products?, slab?);
    if !root.join(super::PACKS).try_exists()? {
        return Ok(Stats {
            capacity,
            allocated_bytes,
            pack_count: 0,
            generations: Default::default(),
            trash_bytes,
            image_capacity,
            images,
            products,
            slab,
        });
    }
    let packs = packs::Packs::new(
        root.join(super::PACKS),
        hpack::Key::user()?,
        pack_capacity(capacity),
    );
    let mut generations = std::collections::BTreeMap::new();
    for generation in packs.generations()? {
        generations.insert(generation, packs.usage(generation)?);
    }
    Ok(Stats {
        capacity,
        allocated_bytes,
        pack_count: generations.values().map(|g| g.packs).sum(),
        generations,
        trash_bytes,
        image_capacity,
        images,
        products,
        slab,
    })
}

/// Bound the store at `root`, and return the bytes freed: rotate the pack
/// generations against `capacity`, evict package images past `images`
/// bytes, then evict images, products and slab hosts together until the
/// whole store holds at most `capacity` bytes. Each eviction takes the
/// least recently used entry first and skips one a process holds open
/// (`pin`). What else the store holds (packs, link slots, live scratch)
/// counts against `capacity` but is not evicted here. First it sweeps the
/// test pass cache's stale locks and expires its old disputes (`passes`).
///
/// It collects only a store root (`owned`), and holds the store open while
/// it runs, so a `clean` refuses beside it. A claimed root (`Owned::Claimed`)
/// first sheds its dead names (`shed`), so their bytes free no live entry.
pub fn gc(root: &Path, capacity: u64, images: u64) -> io::Result<Collected> {
    if !owned(root)?.ours(root, "collect")? {
        return Ok(Collected::default());
    }
    let _gc = lock_gc(root)?;
    let passes = passes::collect(root, std::time::SystemTime::now())?;
    Ok(Collected {
        passes,
        ..gc_locked(root, capacity, images)?
    })
}

fn gc_locked(root: &Path, capacity: u64, images: u64) -> io::Result<Collected> {
    let _open = hold(root)?;
    // Looked at again under `hold`: a `clean` may have retired the root.
    let dead = match owned(root)? {
        Owned::Claimed => shed(root)?,
        _ => Usage::default(),
    };
    let out = |path: &Path| evict(root, path);
    let mut freed = dead.bytes + sweep_slab(root)? + rotate(root, pack_capacity(capacity))?;
    freed += lru(entries(root, Kind::Image)?, images, out)?;
    let mut evictable = Vec::new();
    for kind in Kind::ALL {
        evictable.extend(entries(root, kind)?);
    }
    let held: u64 = evictable.iter().map(|(_, _, bytes)| bytes).sum();
    let total = allocated(root)?;
    let protected_reports = allocated(&root.join(reports::DIRECTORY))?;
    let rest = total.saturating_sub(held);
    let evicted = lru(evictable, capacity.saturating_sub(rest), out)?;
    freed += evicted;
    if matches!(owned(root)?, Owned::Claimed) {
        trim::set_size(root, total.saturating_sub(evicted))?;
    }
    let passes = Passes::default();
    Ok(Collected {
        freed,
        dead,
        passes,
        protected_reports,
        over_capacity: total.saturating_sub(evicted).saturating_sub(capacity),
    })
}

/// What `gc` removed: every byte it freed, of those the dead root names
/// it shed (`shed`), and what it did to the test pass cache (`passes`).
#[derive(Default)]
pub struct Collected {
    pub freed: u64,
    pub dead: Usage,
    pub passes: Passes,
    pub protected_reports: u64,
    pub over_capacity: u64,
}

/// Remove every name in the claimed store root at `root` outside `ENTRIES`
/// and return how many and their allocated bytes. `FORMAT` proves the root
/// is ours, and nothing current writes another root name, so each is dead:
/// what our own older code left. A symlink goes, never its target.
fn shed(root: &Path) -> io::Result<Usage> {
    let names = match fs::read_dir(root) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Usage::default()),
        names => names?,
    };
    let mut dead = Usage::default();
    for name in names {
        let name = name?.file_name();
        if name.to_str().is_some_and(|name| ENTRIES.contains(&name)) {
            continue;
        }
        let path = root.join(name);
        let bytes = allocated(&path)?;
        if unlink(&path)? {
            dead.entries += 1;
            dead.bytes += bytes;
        }
    }
    Ok(dead)
}

/// Remove the name `path`, all of it when it is a directory, and never a
/// symlink's target. Whether it was there.
fn unlink(path: &Path) -> io::Result<bool> {
    let removed = match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_dir() => fs::remove_dir_all(path),
        Ok(_) => fs::remove_file(path),
        Err(e) => Err(e),
    };
    match removed {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        removed => removed.map(|()| true),
    }
}

fn rotate(root: &Path, capacity: u64) -> io::Result<u64> {
    if !root.join(super::PACKS).try_exists()? {
        return Ok(0);
    }
    let mut packs = packs::Packs::new(root.join(super::PACKS), hpack::Key::user()?, capacity);
    let generations = packs.generations()?;
    let Some(&active) = generations.last() else {
        return Ok(0);
    };
    let before = generations
        .iter()
        .try_fold(0, |sum, &g| packs.allocated(g).map(|size| sum + size))?;
    packs.flip(active)?;
    // A reduced capacity for this run can also retire the generation just closed.
    if packs.allocated(active)? > capacity && packs.generations()?.last() == Some(&(active + 1)) {
        packs.flip(active + 1)?;
    }
    let after = packs
        .generations()?
        .into_iter()
        .try_fold(0, |sum, g| packs.allocated(g).map(|size| sum + size))?;
    Ok(before.saturating_sub(after))
}

/// What `gc` evicts from a store, each kind rebuilt on a miss:
/// - package images (PKG §10): `images/<key>` for those this host checked,
///   and `images/received/<builders>/<key>` for those resting on received
///   images;
/// - checked library products (`product::cache_path`): `products/<key>`;
/// - slab hosts (`slab::host`): `slab/<key>`, each a file. A script a link
///   slot keeps names its host by path; the build that delivers it links
///   the host again first.
///
/// Every key is 64 hex digits; no other name there is an entry (a writer
/// stages under its own name and renames into place). Each use opens the
/// entry through `pin`, which holds it shared and marks it used.
#[derive(Clone, Copy)]
enum Kind {
    Image,
    Product,
    Slab,
}
impl Kind {
    const ALL: [Self; 3] = [Self::Image, Self::Product, Self::Slab];
}
const RECEIVED: &str = "received";

/// Each entry of `kind` in the store at `root`, with when it was last used
/// (its modification time, which `pin` sets) and its allocated bytes.
fn entries(root: &Path, kind: Kind) -> io::Result<Vec<(std::time::SystemTime, PathBuf, u64)>> {
    let (name, directory) = match kind {
        Kind::Image => ("images", true),
        Kind::Product => ("products", true),
        Kind::Slab => ("slab", false),
    };
    let top = root.join(name);
    let mut directories = vec![top.clone()];
    if let Kind::Image = kind {
        directories.extend(keyed(&top.join(RECEIVED))?);
    }
    let mut found = Vec::new();
    for parent in directories {
        for path in keyed(&parent)? {
            match fs::symlink_metadata(&path) {
                Ok(meta) if meta.is_dir() == directory && (directory || meta.is_file()) => {
                    found.push((meta.modified()?, path.clone(), allocated(&path)?))
                }
                Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
                _ => {}
            }
        }
    }
    Ok(found)
}

/// The entries of `directory` named by 64 lowercase hex digits; none when
/// it is absent.
fn keyed(directory: &Path) -> io::Result<Vec<PathBuf>> {
    let entries = match fs::read_dir(directory) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        entries => entries?,
    };
    let mut keyed = Vec::new();
    for entry in entries {
        let entry = entry?;
        if entry.file_name().to_str().is_some_and(|name| hex(name, 64)) {
            keyed.push(entry.path());
        }
    }
    Ok(keyed)
}

/// Whether `name` is `len` lowercase hex digits.
fn hex(name: &str, len: usize) -> bool {
    name.len() == len && name.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// Evict guest archives (`CacheDir::GuestArchives`) from `directory` past
/// `budget` bytes, least recently used first, and return the bytes freed. A
/// reader holds an archive's bytes once it has opened it, and a miss
/// rebuilds it, so each goes without a lock.
pub fn gc_archives(directory: &Path, budget: u64) -> io::Result<u64> {
    let mut archives = Vec::new();
    for path in keyed(directory)? {
        match fs::symlink_metadata(&path) {
            Ok(meta) if meta.is_file() => archives.push((meta.modified()?, path, meta.len())),
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
            _ => {}
        }
    }
    lru(archives, budget, |path| match fs::remove_file(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        removed => removed.map(|()| true),
    })
}

/// Evict `entries` (when each was last used, its path, its bytes), least
/// recently used first, until they hold at most `budget` bytes, and return
/// the bytes freed; an entry `evict` declines stays and counts.
fn lru(
    mut entries: Vec<(std::time::SystemTime, PathBuf, u64)>,
    budget: u64,
    mut evict: impl FnMut(&Path) -> io::Result<bool>,
) -> io::Result<u64> {
    entries.sort();
    let mut total: u64 = entries.iter().map(|(_, _, bytes)| bytes).sum();
    let mut freed = 0;
    for (_, path, bytes) in entries {
        if total <= budget {
            break;
        }
        if evict(&path)? {
            total -= bytes;
            freed += bytes;
        }
    }
    Ok(freed)
}

/// Hold the entry directory (`Kind`) at `root` shared, and mark it used,
/// for as long as the returned file lives, so `gc` never evicts an image or
/// product a reader or its producer has open. Creates it when absent; when
/// a `gc` moved it away before the lock held, the lock is taken again on
/// the directory the name now holds.
pub fn pin(root: &Path) -> io::Result<fs::File> {
    let at = |e| super::store_io::failed(root, root, e);
    let mut directories = fs::DirBuilder::new();
    std::os::unix::fs::DirBuilderExt::mode(directories.recursive(true), 0o700);
    loop {
        directories.create(root).map_err(at)?;
        let directory = match fs::File::open(root) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            directory => directory.map_err(at)?,
        };
        super::lock(&directory, libc::LOCK_SH).map_err(at)?;
        if super::still_named(root, &directory).map_err(at)? {
            used(&directory);
            return Ok(directory);
        }
    }
}

/// Hold the entry file (`Kind::Slab`) at `path` shared, and mark it used,
/// as `pin` holds a directory; none when it is absent, so the caller writes
/// it and pins again. When a `gc` moved it away or a writer replaced it
/// before the lock held, the lock is taken again on what the name now holds.
pub fn pin_file(path: &Path) -> io::Result<Option<fs::File>> {
    let at = |e| super::store_io::failed(path, path, e);
    loop {
        let file = match fs::File::open(path) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            file => file.map_err(at)?,
        };
        super::lock(&file, libc::LOCK_SH).map_err(at)?;
        if super::still_named(path, &file).map_err(at)? {
            used(&file);
            return Ok(Some(file));
        }
    }
}

/// How stale an entry's last-use time may be before a use sets it again.
/// Under `relatime` or `noatime` a read sets no time, so a use sets the
/// modification time `gc` orders by; at most once per this interval, so a
/// hot entry is not written on every open.
const USE_RESOLUTION: std::time::Duration = std::time::Duration::from_secs(60);

/// Mark the entry `file` holds used now. An entry the user cannot touch (an
/// installed toolchain's) is still read, and only ages.
fn used(file: &fs::File) {
    let now = std::time::SystemTime::now();
    let fresh = file
        .metadata()
        .and_then(|meta| meta.modified())
        .is_ok_and(|at| now.duration_since(at).is_ok_and(|age| age < USE_RESOLUTION));
    if !fresh {
        let _ = file.set_modified(now);
    }
}

/// Evict the entry (`Kind`) at `path` unless a process holds it (`pin`,
/// `pin_file`): lock it exclusive without waiting, move it into the store's
/// `tmp` and delete it there. A gc killed while deleting leaves it in
/// `tmp`, which the next open of the store sweeps.
fn evict(root: &Path, path: &Path) -> io::Result<bool> {
    let entry = match fs::File::open(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
        entry => entry?,
    };
    if !super::lock(&entry, libc::LOCK_EX | libc::LOCK_NB)? || !super::still_named(path, &entry)? {
        return Ok(false);
    }
    let tmp = root.join(super::TMP);
    match fs::create_dir(&tmp) {
        Err(e) if e.kind() != io::ErrorKind::AlreadyExists => return Err(e),
        _ => {}
    }
    let aside = tmp.join(format!(
        "{}-evicted-{}",
        std::process::id(),
        super::NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ));
    #[expect(
        clippy::disallowed_methods,
        reason = "retires a name before deleting it; publishes nothing a reader trusts after a crash"
    )]
    fs::rename(path, &aside)?;
    #[cfg(test)]
    step()?;
    match entry.metadata()?.is_dir() {
        true => fs::remove_dir_all(&aside)?,
        false => fs::remove_file(&aside)?,
    }
    Ok(true)
}

/// The names a compiler store keeps in its root. Each is written by the
/// store (`packs`, `tmp`, `links`), a build (`slab`, `support`, `code-store`,
/// `products`, `images`) or the test cache (`locks`, `disputes`, `tapes`).
/// A root without the current `FORMAT` that holds anything else is not
/// ours (`owned`); a claimed root's other names are dead (`shed`).
const ENTRIES: &[&str] = &[
    "FORMAT",
    trim::SIZE,
    super::PACKS,
    super::TMP,
    LINKS,
    "slab",
    "support",
    "code-store",
    "products",
    "images",
    "locks",
    "disputes",
    "tapes",
    reports::DIRECTORY,
];

const FORMAT: &[u8] = b"hirsel store 1\n";

/// The store's identity lock, beside its root: `clean` renames the root, so
/// the lock cannot live inside it. The file is never removed.
const LOCK: &str = "lock";
/// The one place `clean` moves a root to before deleting it, beside the
/// root. A clean that is killed while deleting leaves it, and the next
/// clean finishes it.
const TRASH: &str = "trash";

/// `<parent>/<root's name>.<suffix>`.
fn beside(root: &Path, suffix: &str) -> io::Result<std::path::PathBuf> {
    let name = root
        .file_name()
        .ok_or_else(|| io::Error::other(format!("store {} has no name", root.display())))?;
    let mut name = name.to_owned();
    name.push(".");
    name.push(suffix);
    Ok(root.with_file_name(name))
}

/// The identity lock of the content store at `root`, held shared for as
/// long as a `Store` on it is open. It waits while a `clean` holds it.
pub(super) fn hold(root: &Path) -> io::Result<fs::File> {
    let path = beside(root, LOCK)?;
    let file = identity(&path)?;
    super::lock(&file, libc::LOCK_SH).map_err(|e| super::store_io::failed(root, &path, e))?;
    Ok(file)
}

fn identity(path: &Path) -> io::Result<fs::File> {
    std::os::unix::fs::OpenOptionsExt::mode(
        fs::OpenOptions::new().read(true).write(true).create(true),
        0o600,
    )
    .open(path)
}

/// Claim the root of `store` when it is claimable (`Owned::Claimable`):
/// discard replaceable entries except `tmp`, then write `FORMAT`. That is
/// what a store root is before its first open finishes, whether the open is
/// running or was killed, and what a crash leaves when it loses or empties
/// `FORMAT`; an explicit `--store` naming a directory of the user's own
/// files is never claimed, so `clean` never retires it.
///
/// `FORMAT` is a cache claim, not a durable name: nothing reader-trusted
/// rests on it surviving a crash, since a lost or empty one re-claims the
/// store, so it is written without a sync (docs/spec/launch.md "Durable
/// publication": the driver's caches never sync). Openers claim under an
/// exclusive lock on the root directory and look again under it, so a
/// second claimer never discards what the first published. `FORMAT` goes
/// last: an open killed while claiming leaves a claimable root.
pub(super) fn claim(store: &Store) -> io::Result<()> {
    let root = store.root();
    if !matches!(owned(root)?, Owned::Claimable) {
        return Ok(());
    }
    let directory = fs::File::open(root)?;
    super::lock(&directory, libc::LOCK_EX)?;
    if !matches!(owned(root)?, Owned::Claimable) {
        return Ok(());
    }
    let mut names = fs::read_dir(root)?
        .map(|entry| entry.map(|entry| entry.file_name()))
        .collect::<io::Result<Vec<_>>>()?;
    names.sort();
    for name in names {
        // `tmp` holds this open's scratch and other openers' locked
        // scratch; `sweep` owns it.
        if name == "FORMAT" || name == super::TMP || name == reports::DIRECTORY {
            continue;
        }
        #[cfg(test)]
        step()?;
        unlink(&root.join(name))?;
    }
    // Staged in a locked scratch directory, which a later open sweeps if
    // this one is killed: the root never holds a name outside `ENTRIES`.
    // `rename` (`renameat`) replaces a torn `FORMAT` and needs no `linkat`
    // syscall, which confined `check_library` workers lack.
    let scratch = store.scratch()?;
    let staged = scratch.path().join("FORMAT");
    fs::write(&staged, FORMAT)?;
    #[cfg(test)]
    step()?;
    #[expect(
        clippy::disallowed_methods,
        reason = "a cache claim: a lost or torn FORMAT re-claims the store, so a reader trusts nothing it publishes after a crash"
    )]
    fs::rename(&staged, root.join("FORMAT"))?;
    Ok(())
}

/// What a directory is to the store that names it.
enum Owned {
    Absent,
    /// A store root: `FORMAT` holds the store format. Any name it holds
    /// outside `ENTRIES` is dead, left by our own older code (`shed`).
    Claimed,
    /// Nothing but store entries, and `FORMAT` is absent or an empty
    /// regular file: an open killed before publishing `FORMAT`, or an
    /// un-synced write whose data block a crash lost, which the next open
    /// claims (`claim`).
    Claimable,
    /// Not a store root, and why: not a directory, a symlink, a `FORMAT`
    /// that is not a regular file or holds non-empty bytes other than the
    /// current store format, or, without the current `FORMAT`, an entry
    /// that is not a store entry.
    Foreign(String),
}

impl Owned {
    /// Whether `clean` or `gc` (`verb`) acts on it; a foreign tree is
    /// refused.
    fn ours(self, root: &Path, verb: &str) -> io::Result<bool> {
        match self {
            Owned::Absent => Ok(false),
            Owned::Claimed | Owned::Claimable => Ok(true),
            Owned::Foreign(why) => Err(io::Error::other(format!(
                "refusing to {verb} {}: {why}",
                root.display()
            ))),
        }
    }
}

fn owned(root: &Path) -> io::Result<Owned> {
    let refuse = |why: String| Ok(Owned::Foreign(why));
    match fs::symlink_metadata(root) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Owned::Absent),
        Err(e) => return Err(e),
        Ok(meta) if !meta.is_dir() => {
            return refuse("it is not a directory with the compiler store format".into());
        }
        Ok(_) => {}
    }
    let format = root.join("FORMAT");
    // `None` when `FORMAT` is there but is not a regular file.
    let held = match fs::symlink_metadata(&format) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Some(Vec::new()),
        Ok(meta) if meta.is_file() => {
            let mut held = Vec::new();
            io::Read::read_to_end(
                &mut io::Read::take(fs::File::open(&format)?, FORMAT_BOUND),
                &mut held,
            )?;
            Some(held)
        }
        _ => None,
    };
    // The current `FORMAT` proves the root ours whatever else it holds;
    // without it, one stray name refuses (a mistyped `--store`).
    if held.as_deref() == Some(FORMAT) {
        return Ok(Owned::Claimed);
    }
    let mut names = fs::read_dir(root)?
        .map(|entry| entry.map(|entry| entry.file_name()))
        .collect::<io::Result<Vec<_>>>()?;
    names.sort();
    if let Some(stray) = names
        .iter()
        .find(|name| !name.to_str().is_some_and(|name| ENTRIES.contains(&name)))
    {
        return refuse(format!(
            "{} is not a compiler store entry",
            root.join(stray).display()
        ));
    }
    match held {
        // Absent (open killed before writing `FORMAT`) or empty (un-synced
        // write lost its data block on crash).
        Some(held) if held.is_empty() => Ok(Owned::Claimable),
        _ => refuse(format!(
            "{} is not a regular file holding the compiler store format",
            format.display()
        )),
    }
}

/// How much of `FORMAT` the store reads: one byte past `FORMAT` suffices to
/// tell an exact match from any longer file.
const FORMAT_BOUND: u64 = FORMAT.len() as u64 + 1;

/// Remove the compiler store at `root`, only when `root` is a store: a
/// directory, not a symlink, whose `FORMAT` is a regular file holding the
/// store format (`Owned::Claimed`, any other name in it dead), or whose
/// every entry is a store entry (`ENTRIES`) and whose `FORMAT` is absent or
/// an empty regular file (`Owned::Claimable`). Otherwise refuse and leave
/// the tree as it is.
///
/// `clean` takes the store's identity lock exclusive and refuses while any
/// process holds the store open, a resident compiler included. Under the
/// lock it first finishes a killed clean's trash, then renames the root to
/// the trash and deletes it there, `FORMAT` last. When reports are present
/// their paths must not move: remove the other entries in place instead.
pub fn clean(root: &Path) -> io::Result<()> {
    match retire(root)? {
        Some(lock) => finish(root, &lock),
        None => Ok(()),
    }
}

/// Check the store at `root` and, when it or a killed clean's trash is
/// there to remove, take its identity lock exclusive; refuse while any
/// process holds it open. Nothing is touched before the check, the lock
/// file included.
fn retire(root: &Path) -> io::Result<Option<fs::File>> {
    let trash = beside(root, TRASH)?;
    let (root_ours, trash_ours) = (
        owned(root)?.ours(root, "clean")?,
        owned(&trash)?.ours(&trash, "clean")?,
    );
    if !root_ours && !trash_ours {
        return Ok(None);
    }
    let lock = identity(&beside(root, LOCK)?)?;
    if !super::lock(&lock, libc::LOCK_EX | libc::LOCK_NB)? {
        return Err(io::Error::other(format!(
            "refusing to clean {}: store in use: another hirsel process has it open \
             (a resident compiler holds it for as long as it runs); stop it and retry",
            root.display()
        )));
    }
    Ok(Some(lock))
}

/// Under the identity lock (`retire`), finish a killed clean's trash, then
/// rename the root to the trash and delete it there.
fn finish(root: &Path, _lock: &fs::File) -> io::Result<()> {
    let trash = beside(root, TRASH)?;
    // No store is open, so neither name can change under us.
    if owned(&trash)?.ours(&trash, "clean")? {
        discard(&trash)?;
    }
    if owned(root)?.ours(root, "clean")? {
        if root.join(reports::DIRECTORY).symlink_metadata().is_ok() {
            // Promised names cannot move, even briefly. With reports present,
            // restartable deletion of the replaceable siblings is sufficient.
            for entry in fs::read_dir(root)? {
                let entry = entry?;
                if entry.file_name() != reports::DIRECTORY && entry.file_name() != "FORMAT" {
                    unlink(&entry.path())?;
                }
            }
            unlink(&root.join("FORMAT"))?;
            return Ok(());
        }
        #[cfg(test)]
        step()?;
        #[expect(
            clippy::disallowed_methods,
            reason = "retires a name before deleting it; publishes nothing a reader trusts after a crash"
        )]
        fs::rename(root, &trash)?;
        discard(&trash)?;
    }
    Ok(())
}

/// `hirsel cache clean` over every directory of the user cache
/// (`CacheDir`). Each is checked before any is touched, so a refusal
/// changes nothing anywhere. Then the store goes (`clean`), and every
/// fetched package and guest archive; each registry's verified state stays,
/// as what the package store trusts, and is bounded (`registry_fetch`).
pub fn clean_cache() -> io::Result<()> {
    use hirsel_config_schema::user_config::CacheDir;
    let mut store = None;
    let mut removals = Vec::new();
    for class in CacheDir::ALL {
        let directory = class.path()?;
        match class {
            CacheDir::Store => store = Some(directory),
            CacheDir::Packages => {
                let entries = removable(&directory, package_entry)?;
                removals.push((directory, entries));
            }
            CacheDir::GuestArchives => {
                let entries = removable(&directory, archive_entry)?;
                removals.push((directory, entries));
            }
        }
    }
    let store = store.expect("the cache has a store");
    // Held until every directory is gone, so no build starts beside it.
    let lock = retire(&store)?;
    if let Some(lock) = &lock {
        finish(&store, lock)?;
    }
    for (directory, entries) in removals {
        remove(&directory, entries)?;
    }
    drop(lock);
    Ok(())
}

/// What `clean` does with an entry of a cache directory.
enum Entry {
    Remove,
    Keep,
    /// Not an entry Hirsel writes there: this path.
    Foreign(PathBuf),
}

/// A package store entry: sources (`<2 hex>/<62 hex>`), git commit records
/// (`git/<64 hex>`) and archives (`<64 hex>`) go, as does a write a killed
/// process left (`.tmp*`); each registry's state (`registry`) stays.
fn package_entry(path: &Path, name: &str, meta: &fs::Metadata) -> io::Result<Entry> {
    Ok(match name {
        "registry" if meta.is_dir() => Entry::Keep,
        "git" if meta.is_dir() => files_only(path, |name| hex(name, 64))?,
        name if hex(name, 2) && meta.is_dir() => files_only(path, |name| hex(name, 62))?,
        name if (hex(name, 64) || temporary(name)) && meta.is_file() => Entry::Remove,
        _ => Entry::Foreign(path.to_owned()),
    })
}

/// A guest archive (`<64 hex>`) or a write a killed process left.
fn archive_entry(path: &Path, name: &str, meta: &fs::Metadata) -> io::Result<Entry> {
    Ok(match (hex(name, 64) || temporary(name)) && meta.is_file() {
        true => Entry::Remove,
        false => Entry::Foreign(path.to_owned()),
    })
}

/// A file an atomic write staged beside its target (`tempfile`'s name).
fn temporary(name: &str) -> bool {
    name.starts_with(".tmp")
}

/// `Remove` when `directory` holds only regular files that are `named` or
/// temporaries, else the first that is not.
fn files_only(directory: &Path, named: impl Fn(&str) -> bool) -> io::Result<Entry> {
    for entry in fs::read_dir(directory)? {
        let entry = entry?;
        let name = entry.file_name();
        if !(name
            .to_str()
            .is_some_and(|name| named(name) || temporary(name))
            && entry.file_type()?.is_file())
        {
            return Ok(Entry::Foreign(entry.path()));
        }
    }
    Ok(Entry::Remove)
}

/// The entries `clean` removes from the cache directory `directory`, or a
/// refusal naming the first that is not an entry Hirsel writes there.
fn removable(
    directory: &Path,
    entry: fn(&Path, &str, &fs::Metadata) -> io::Result<Entry>,
) -> io::Result<Vec<PathBuf>> {
    let refuse =
        |why: String| io::Error::other(format!("refusing to clean {}: {why}", directory.display()));
    match fs::symlink_metadata(directory) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e),
        Ok(meta) if !meta.is_dir() => return Err(refuse("it is not a directory".into())),
        Ok(_) => {}
    }
    let mut paths = fs::read_dir(directory)?
        .map(|entry| entry.map(|entry| entry.path()))
        .collect::<io::Result<Vec<_>>>()?;
    paths.sort();
    let mut removable = Vec::new();
    for path in paths {
        let meta = fs::symlink_metadata(&path)?;
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("");
        match entry(&path, name, &meta)? {
            Entry::Remove => removable.push(path),
            Entry::Keep => {}
            Entry::Foreign(path) => {
                return Err(refuse(format!(
                    "{} is not an entry Hirsel writes there",
                    path.display()
                )));
            }
        }
    }
    Ok(removable)
}

/// Remove `entries` of `directory`, then `directory` once nothing it keeps
/// is left. Each file in them is whole (written aside and renamed into
/// place), so a clean killed part way leaves fewer files, never a damaged
/// one, and a file a concurrent write adds stays.
fn remove(directory: &Path, entries: Vec<PathBuf>) -> io::Result<()> {
    let tolerated = |result: io::Result<()>| match result {
        Err(e)
            if !matches!(
                e.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::DirectoryNotEmpty
            ) =>
        {
            Err(e)
        }
        _ => Ok(()),
    };
    for path in entries {
        let files = match fs::symlink_metadata(&path) {
            Ok(meta) if meta.is_dir() => fs::read_dir(&path),
            _ => {
                tolerated(fs::remove_file(&path))?;
                continue;
            }
        };
        for file in files? {
            tolerated(fs::remove_file(file?.path()))?;
        }
        tolerated(fs::remove_dir(&path))?;
    }
    tolerated(fs::remove_dir(directory))
}

/// Delete the trash `owned` accepted: every entry, then `FORMAT`, then the
/// directory.
fn discard(trash: &Path) -> io::Result<()> {
    let mut names = fs::read_dir(trash)?
        .map(|entry| entry.map(|entry| entry.file_name()))
        .collect::<io::Result<Vec<_>>>()?;
    names.sort();
    names.retain(|name| name != "FORMAT");
    names.push("FORMAT".into());
    for name in names {
        #[cfg(test)]
        step()?;
        unlink(&trash.join(name))?;
    }
    #[cfg(test)]
    step()?;
    fs::remove_dir(trash)
}

#[cfg(test)]
thread_local! {
    /// Test kill points: the number of `step`s this thread's store open,
    /// claim and clean pass before the next one fails, as a killed process
    /// would stop there. Each failure releases what a kill releases.
    pub(crate) static KILL_AFTER: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
}

#[cfg(test)]
pub(crate) fn step() -> io::Result<()> {
    KILL_AFTER.with(|kill| match kill.get() {
        Some(0) => Err(io::Error::other("killed at a test step")),
        Some(n) => {
            kill.set(Some(n - 1));
            Ok(())
        }
        None => Ok(()),
    })
}
