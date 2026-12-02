//! The content stores' layout.
//!
//! A content store (`Store::cas`) keeps its records, blobs and std sides as
//! entries of its packs (`packs`), and signed records in `signed/`. A std
//! side is a namespace of those packs: its entries carry the side's origin.
//! The packs bound themselves: collection is their generation flip, which
//! keeps what builds read and drops what no build read for a generation, so
//! nothing walks the store. A build that has begun reading a side keeps its
//! packs mapped through any flip (`packs`), and copies forward what it read.
//! Linked executables are never stored: `links/` beside the packs holds a
//! bounded set of link slots (`native_debug::detached::slots`).
use super::{Store, lock};
use hirsel_core_ids::ContentHash;
use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};

/// Signed records received from a remote cache, by signer (`signed`).
pub(super) const REMOTE: &str = "signed";
/// Link slots (`native_debug::detached::slots`): linked images, which are
/// not entries of the store.
pub(crate) const LINKS: &str = "links";
/// The per-user store's directory name.
const USER: &str = "cas";

/// The user's content store: every build's objects and records, beside the
/// package cache in the user's hirsel cache directory.
pub fn user() -> io::Result<PathBuf> {
    Ok(hirsel_pkg::user_config::cache_root()?.join(USER))
}
/// The user's package images (PKG §10), beside the content store: each a
/// store of its own, named by its image key.
pub fn images() -> io::Result<PathBuf> {
    Ok(hirsel_pkg::user_config::cache_root()?.join("images"))
}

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

    /// Remove `path`, a directory or file, by renaming it into a scratch
    /// directory first, so a crash leaves a temporary, never half of it.
    pub fn retire(&self, path: &Path) -> io::Result<()> {
        let at = |e| self.failed(path, e);
        if present(fs::symlink_metadata(path)).map_err(at)?.is_none() {
            return Ok(());
        }
        let trash = self.scratch()?;
        present(fs::rename(path, trash.path().join("retired"))).map_err(at)?;
        Ok(())
    }

    /// The file `name` in the store's root, held under an exclusive lock
    /// until dropped.
    pub(crate) fn hold(&self, name: &str) -> io::Result<File> {
        let path = self.root.join(name);
        lock_file(&path, libc::LOCK_EX).map_err(|e| self.failed(&path, e))
    }
}

fn lock_file(path: &Path, flags: libc::c_int) -> io::Result<File> {
    let file = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(path)?;
    if lock(&file, flags)? {
        Ok(file)
    } else {
        Err(io::ErrorKind::WouldBlock.into())
    }
}

fn present<T>(result: io::Result<T>) -> io::Result<Option<T>> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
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
