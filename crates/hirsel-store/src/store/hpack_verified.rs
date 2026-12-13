use super::{Key, Refusal};
use rustc_hash::FxHashMap;
use std::fs::Metadata;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, LazyLock, Mutex};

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
    index: Result<Index, Refusal>,
}

#[derive(Default)]
struct Table {
    by_file: FxHashMap<(u64, u64, usize), Verdict>,
    swept: usize,
}

static VERIFIED: LazyLock<Mutex<Table>> = LazyLock::new(Default::default);

pub(super) fn reuse(path: &Path, file: FileId, key: &Key) -> Option<Result<Index, Refusal>> {
    let table = VERIFIED.lock().unwrap();
    let verdict = table.by_file.get(&(file.dev, file.ino, key.address()))?;
    (verdict.file == file && verdict.path == path).then(|| verdict.index.clone())
}

pub(super) fn remember(path: &Path, file: FileId, key: &Key, index: Result<Index, Refusal>) {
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

/// Carry verdict across rename: ctime and path change, bytes and inode do not.
pub(in crate::store) fn renamed(from: &Path, to: &Path, file: FileId, key: &Key) {
    let mut table = VERIFIED.lock().unwrap();
    if let Some(verdict) = table.by_file.get_mut(&(file.dev, file.ino, key.address()))
        && verdict.path == from
        && verdict.file.len == file.len
        && verdict.file.mtime == file.mtime
    {
        verdict.path = to.to_owned();
        verdict.file = file;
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
