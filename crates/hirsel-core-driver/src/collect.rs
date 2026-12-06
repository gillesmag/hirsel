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
use std::path::Path;

/// Link slots (`native_debug::detached::slots`): linked images, which are
/// not entries of the store.
pub(crate) const LINKS: &str = "links";
pub fn capacity() -> io::Result<u64> {
    Ok(hirsel_pkg::user_config::load()
        .map_err(io::Error::other)?
        .and_then(|c| c.store_capacity_bytes)
        .unwrap_or(packs::CAPACITY))
}
pub use hirsel_pkg::user_config::compiler_store as user;
impl Store {
    /// The content store at `root`.
    pub fn cas(root: &Path) -> io::Result<Self> {
        Self::open(root, super::Trust::Cache)
    }

    /// A bounded artifact store in the content-store layout, made to be
    /// copied or installed: its packs are a product's (`Trust::Product`).
    pub(crate) fn cas_artifact(root: &Path) -> io::Result<Self> {
        Self::open(root, super::Trust::Product)
    }

    /// The std side under `key`: this store's packs, its entries under the
    /// side's own origin.
    pub(crate) fn side(&self, key: ContentHash) -> Self {
        let mut side = self.clone();
        side.origin =
            ContentHash::of_parts("hirsel.store-side.v1", [&self.origin[..], &key.0[..]]).0;
        side
    }
}

/// Each object record in the content store at `root`, by its key, with its
/// object's bytes.
#[cfg(test)]
pub(crate) fn cached_objects(root: &Path) -> std::collections::BTreeMap<ContentHash, Vec<u8>> {
    let store = Store::cas(root).unwrap();
    store
        .record_keys()
        .unwrap()
        .into_iter()
        .filter_map(|key| {
            Some((
                key,
                crate::native_object::load(&store, key).unwrap()?.1.bytes,
            ))
        })
        .collect()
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
    pub capacity: u64,
    pub pack_count: usize,
    pub generations: std::collections::BTreeMap<u64, Generation>,
    /// What a killed `clean` left to delete; the next `clean` removes it.
    pub trash_bytes: u64,
}

pub fn stats(root: &Path) -> io::Result<Stats> {
    let capacity = capacity()?;
    let trash_bytes = trash_bytes(root)?;
    if !root.join(super::PACKS).try_exists()? {
        return Ok(Stats {
            capacity,
            pack_count: 0,
            generations: Default::default(),
            trash_bytes,
        });
    }
    let packs = packs::Packs::new(root.join(super::PACKS), hpack::Key::user()?, capacity);
    let mut generations = std::collections::BTreeMap::new();
    for generation in packs.generations()? {
        generations.insert(generation, packs.usage(generation)?);
    }
    Ok(Stats {
        capacity,
        pack_count: generations.values().map(|g| g.packs).sum(),
        generations,
        trash_bytes,
    })
}

pub fn gc(root: &Path, capacity: u64) -> io::Result<u64> {
    if !root.join(super::PACKS).try_exists()? {
        return Ok(0);
    }
    let packs = packs::Packs::new(root.join(super::PACKS), hpack::Key::user()?, capacity);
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

/// The names a compiler store keeps in its root. Each is written by the
/// store (`packs`, `tmp`, `links`), a build (`slab`, `support`, `code-store`,
/// `products`, `images`) or the test cache (`locks`, `disputes`, `tapes`).
/// `clean` removes no root that holds anything else.
const ENTRIES: &[&str] = &[
    "FORMAT",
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

/// Write `FORMAT` into the root of `store` when it has none and every
/// entry it holds is a store entry (`ENTRIES`). That is what a store root
/// is before its first open finishes, whether the open is running or was
/// killed; an explicit `--store` naming a directory of the user's own files
/// is never claimed, so `clean` never retires it.
pub(super) fn claim(store: &Store) -> io::Result<()> {
    let root = store.root();
    if !matches!(owned(root)?, Owned::Claimable) {
        return Ok(());
    }
    // Staged in a locked scratch directory, which a later open sweeps if
    // this one is killed: the root never holds a name outside `ENTRIES`.
    let scratch = store.scratch()?;
    let staged = scratch.path().join("FORMAT");
    fs::write(&staged, FORMAT)?;
    #[cfg(test)]
    step()?;
    match fs::hard_link(&staged, root.join("FORMAT")) {
        Err(e) if e.kind() != io::ErrorKind::AlreadyExists => Err(e),
        _ => Ok(()),
    }
}

/// What a directory is to the store that names it.
enum Owned {
    Absent,
    /// A store root: `FORMAT` holds the store format.
    Claimed,
    /// No `FORMAT` yet, and nothing but store entries.
    Claimable,
    /// Not a store root, and why: not a directory, a symlink, a `FORMAT`
    /// that is not a regular file holding the store format, or an entry
    /// that is not a store entry.
    Foreign(String),
}

impl Owned {
    /// Whether `clean` removes it; a foreign tree is refused.
    fn ours(self, root: &Path) -> io::Result<bool> {
        match self {
            Owned::Absent => Ok(false),
            Owned::Claimed | Owned::Claimable => Ok(true),
            Owned::Foreign(why) => Err(io::Error::other(format!(
                "refusing to clean {}: {why}",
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
    let format = root.join("FORMAT");
    match fs::symlink_metadata(&format) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Owned::Claimable),
        Ok(meta) if meta.is_file() => {
            let mut held = Vec::new();
            io::Read::read_to_end(
                &mut io::Read::take(fs::File::open(&format)?, FORMAT.len() as u64 + 1),
                &mut held,
            )?;
            if held == FORMAT {
                return Ok(Owned::Claimed);
            }
        }
        _ => {}
    }
    refuse(format!(
        "{} is not a regular file holding the compiler store format",
        format.display()
    ))
}

/// Remove the compiler store at `root`, only when `root` is, in full, a
/// store: a directory, not a symlink, whose every entry is a store entry
/// (`ENTRIES`) and whose `FORMAT`, if it has one yet, is a regular file with
/// the store format. Otherwise refuse and leave the tree as it is.
///
/// `clean` takes the store's identity lock exclusive and refuses while any
/// process holds the store open, a resident compiler included. Under the
/// lock it first finishes a killed clean's trash, then renames the root to
/// the trash and deletes it there, `FORMAT` last, so the trash is a store
/// at every point a kill can leave it and the next clean removes it.
pub fn clean(root: &Path) -> io::Result<()> {
    let trash = beside(root, TRASH)?;
    // Refuse before touching the tree, lock file included.
    let (root_ours, trash_ours) = (owned(root)?.ours(root)?, owned(&trash)?.ours(&trash)?);
    if !root_ours && !trash_ours {
        return Ok(());
    }
    let lock = identity(&beside(root, LOCK)?)?;
    if !super::lock(&lock, libc::LOCK_EX | libc::LOCK_NB)? {
        return Err(io::Error::other(format!(
            "refusing to clean {}: store in use: another hirsel process has it open \
             (a resident compiler holds it for as long as it runs); stop it and retry",
            root.display()
        )));
    }
    // No store is open, so neither name can change under us.
    if owned(&trash)?.ours(&trash)? {
        discard(&trash)?;
    }
    if owned(root)?.ours(root)? {
        #[cfg(test)]
        step()?;
        fs::rename(root, &trash)?;
        discard(&trash)?;
    }
    Ok(())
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
        let path = trash.join(name);
        let removed = match fs::symlink_metadata(&path) {
            Ok(meta) if meta.is_dir() => fs::remove_dir_all(&path),
            Ok(_) => fs::remove_file(&path),
            Err(e) => Err(e),
        };
        match removed {
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
            _ => {}
        }
    }
    #[cfg(test)]
    step()?;
    fs::remove_dir(trash)
}

/// The bytes a killed clean left in its trash, which `stats` reports.
fn trash_bytes(root: &Path) -> io::Result<u64> {
    fn walk(path: &Path) -> io::Result<u64> {
        let meta = match fs::symlink_metadata(path) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(0),
            meta => meta?,
        };
        if !meta.is_dir() {
            return Ok(meta.len());
        }
        fs::read_dir(path)?.try_fold(0, |sum, entry| Ok(sum + walk(&entry?.path())?))
    }
    walk(&beside(root, TRASH)?)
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
