//! The verdict this process reached on each local pack it opened, so each
//! version of a pack file is checked once, whether it passed or was refused.
//!
//! A pack is written whole under a temporary name and renamed in, never
//! written in place (`hpack` module docs). The same file under the same key
//! holds the same bytes for as long as it exists, so the outcome of checking
//! its index and Mac is the same each time: a later open in this process
//! reuses the verdict instead of hashing the index again. A refusal is kept
//! as well as a pass, so a pack another key wrote is not opened again, and a
//! pass hands back the checked index; no pack is ever accepted without its
//! whole check.
//!
//! Without it, every `Packs` (one per short-lived `Store`) and every lookup
//! miss (which lists the packs again) re-hashed the index of every pack in
//! the cache, and a pack this key refuses is never kept between listings.
//! A process whose key is not the one that wrote the shared cache refused
//! all of them, hundreds of times over, so its cost grew with the size of
//! the cache rather than with what it read.
//!
//! A verdict is bound to the file's device, inode, length, modification and
//! change times, and to the key. A copied, replaced or rewritten file differs
//! in one of them and is checked whole again. The row payload checks
//! (`Pack::entry`) are shared through a passing verdict too, so a row is
//! checked once per process, not once per `Packs`.
//!
//! Only the verdict is kept, never the mapping, so a pack another process
//! merges or flips away is not held on disk by this one. A verdict lives
//! while its file is linked: when the table doubles past its last sweep, the
//! verdicts whose path no longer names the same file are dropped.
use super::Key;
use rustc_hash::FxHashMap;
use std::fs::Metadata;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, LazyLock, Mutex};

/// What names one version of one file: a copy, a replacement under the same
/// name or a write in place changes at least one field.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct FileId {
    dev: u64,
    ino: u64,
    len: u64,
    mtime: (i64, i64),
    ctime: (i64, i64),
}

impl FileId {
    pub fn of(metadata: &Metadata) -> Self {
        Self {
            dev: metadata.dev(),
            ino: metadata.ino(),
            len: metadata.len(),
            mtime: (metadata.mtime(), metadata.mtime_nsec()),
            ctime: (metadata.ctime(), metadata.ctime_nsec()),
        }
    }
}

/// A local pack's checked index fields, and its rows' payload checks.
#[derive(Clone)]
pub(super) struct Index {
    pub(super) rows_at: usize,
    pub(super) rows: usize,
    pub(super) bits: u32,
    pub(super) origins: Vec<[u8; 32]>,
    pub(super) has_revised: bool,
    pub(super) checked: Arc<[AtomicBool]>,
}

struct Verdict {
    path: PathBuf,
    file: FileId,
    /// Held, so no other key takes its address while the verdict lives.
    _key: Key,
    /// The checked index, or `None` when the pack was refused.
    index: Option<Index>,
}

#[derive(Default)]
struct Table {
    /// By device, inode and key address.
    by_file: FxHashMap<(u64, u64, usize), Verdict>,
    swept: usize,
}

static VERIFIED: LazyLock<Mutex<Table>> = LazyLock::new(Default::default);

/// This process's verdict on `file` at `path` under `key`, if it has checked
/// that same file under that same key: its index, or `None` if refused.
pub(super) fn reuse(path: &Path, file: FileId, key: &Key) -> Option<Option<Index>> {
    let table = VERIFIED.lock().unwrap();
    let verdict = table.by_file.get(&(file.dev, file.ino, key.address()))?;
    (verdict.file == file && verdict.path == path).then(|| verdict.index.clone())
}

/// Record the verdict of checking `file` at `path` whole under `key`.
pub(super) fn remember(path: &Path, file: FileId, key: &Key, index: Option<Index>) {
    let mut table = VERIFIED.lock().unwrap();
    table.by_file.insert(
        (file.dev, file.ino, key.address()),
        Verdict {
            path: path.to_owned(),
            file,
            _key: key.clone(),
            index,
        },
    );
    if table.by_file.len() >= (2 * table.swept).max(64) {
        table.by_file.retain(|_, verdict| {
            std::fs::symlink_metadata(&verdict.path)
                .is_ok_and(|metadata| FileId::of(&metadata) == verdict.file)
        });
        table.swept = table.by_file.len();
    }
}

#[cfg(any(test, feature = "test-internals"))]
pub mod tests {
    use super::FileId;
    use rustc_hash::FxHashMap;
    use std::path::Path;
    use std::sync::{LazyLock, Mutex};

    static CHECKS: LazyLock<Mutex<FxHashMap<(u64, u64), usize>>> = LazyLock::new(Default::default);

    pub(in crate::store) fn count_check(file: FileId) {
        *CHECKS
            .lock()
            .unwrap()
            .entry((file.dev, file.ino))
            .or_default() += 1;
    }

    /// How many times this process checked the index of the file now at
    /// `path` whole. Counted per file, so laws running in parallel do not
    /// see each other's packs.
    pub fn index_checks(path: &Path) -> usize {
        let metadata = std::fs::metadata(path).unwrap();
        let file = FileId::of(&metadata);
        CHECKS
            .lock()
            .unwrap()
            .get(&(file.dev, file.ino))
            .copied()
            .unwrap_or(0)
    }
}
