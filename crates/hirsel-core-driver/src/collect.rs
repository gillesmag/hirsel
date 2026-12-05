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
}

pub fn stats(root: &Path) -> io::Result<Stats> {
    let capacity = capacity()?;
    if !root.join(super::PACKS).try_exists()? {
        return Ok(Stats {
            capacity,
            pack_count: 0,
            generations: Default::default(),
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

/// Remove the compiler store at `root`, only when `root` is, in full, a
/// store: a directory, not a symlink, whose `FORMAT` is a regular file with
/// the store format and whose every entry is a store entry (`ENTRIES`).
/// Otherwise refuse and leave the tree as it is.
pub fn clean(root: &Path) -> io::Result<()> {
    let refuse = |why: String| {
        Err(io::Error::other(format!(
            "refusing to clean {}: {why}",
            root.display()
        )))
    };
    match fs::symlink_metadata(root) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
        Ok(meta) if !meta.is_dir() => {
            return refuse("it is not a directory with the compiler store format".into());
        }
        Ok(_) => {}
    }
    let format = root.join("FORMAT");
    if !fs::symlink_metadata(&format).is_ok_and(|meta| meta.is_file())
        || fs::read(&format)? != FORMAT
    {
        return refuse(format!(
            "{} is not a regular file holding the compiler store format",
            format.display()
        ));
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
    let parent = root
        .parent()
        .ok_or_else(|| io::Error::other("store has no parent"))?;
    let trash = tempfile::tempdir_in(parent)?;
    fs::rename(root, trash.path().join("store"))?;
    trash.close()
}

const FORMAT: &[u8] = b"hirsel store 1\n";

pub(super) fn claim(root: &Path) -> io::Result<()> {
    // Only claim an empty directory. An explicit --store can point at an
    // existing workspace, which cache clean must never retire.
    if fs::read_dir(root)?.next().is_none() {
        let marker = root.join("FORMAT");
        let mut stage = tempfile::NamedTempFile::new_in(root)?;
        std::io::Write::write_all(&mut stage, FORMAT)?;
        match stage.persist_noclobber(marker) {
            Ok(_) => (),
            Err(e) if e.error.kind() == io::ErrorKind::AlreadyExists => (),
            Err(e) => return Err(e.error),
        }
    }
    Ok(())
}
