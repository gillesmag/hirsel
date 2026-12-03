//! The package images a designation's `check_library` workers checked
//! (`packages.md` §10). A worker reads the accepted images and writes only
//! its own staging directory; the supervisor alone moves a staged image in.
use crate::Service;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// Where a designation keeps the package images its workers checked.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ImageCache {
    /// The cache directory. `None` keeps it in the designation's private
    /// directory, which is removed with the designation.
    pub directory: Option<PathBuf>,
    /// The most bytes the accepted images may hold together.
    pub byte_limit: u64,
}

/// One worker's view of the cache: the accepted images, and its own staging
/// directory, removed when this drops.
pub(crate) struct Staging {
    pub(crate) accepted: PathBuf,
    pub(crate) staged: PathBuf,
    limit: u64,
}

impl Drop for Staging {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.staged);
    }
}

fn private(directory: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(directory)?;
    std::fs::set_permissions(directory, std::fs::Permissions::from_mode(0o700))
}

/// The summed file lengths below `directory`.
fn bytes(directory: &Path) -> u64 {
    let Ok(entries) = std::fs::read_dir(directory) else {
        return 0;
    };
    entries
        .flatten()
        .map(|entry| match entry.file_type() {
            Ok(kind) if kind.is_dir() => bytes(&entry.path()),
            _ => entry.metadata().map_or(0, |metadata| metadata.len()),
        })
        .sum()
}

impl Service {
    /// The staging directory of the job named `job`, when this service keeps images.
    pub(crate) fn stage(&self, job: &str) -> std::io::Result<Option<Staging>> {
        let Some((cache, limit)) = &self.images else {
            return Ok(None);
        };
        Staging::new(cache, job, *limit).map(Some)
    }

    pub(crate) fn stage_guest(&self, job: &str) -> std::io::Result<Option<Staging>> {
        let Some((_, limit)) = self.images.as_ref().filter(|(_, limit)| *limit > 0) else {
            return Ok(None);
        };
        Staging::new(&self.scratch.join("checked-guests"), job, *limit).map(Some)
    }

    /// Move each image a finished worker staged into the accepted images,
    /// within the byte limit. An image that cannot be kept is dropped with
    /// the staging directory, and costs only a later check.
    pub(crate) fn promote(&self, staging: &Staging) {
        let Ok(staged) = std::fs::read_dir(&staging.staged) else {
            return;
        };
        // No worker takes a seat while images are replaced or evicted.
        self.grant
            .with_running(|running| staging.promote(staged, staging.limit, running == 1));
    }
}

impl Staging {
    fn new(cache: &Path, job: &str, limit: u64) -> std::io::Result<Self> {
        let staging = Staging {
            accepted: cache.join("images"),
            staged: cache.join("staging").join(job),
            limit,
        };
        private(cache)?;
        private(&staging.accepted)?;
        private(&staging.staged)?;
        Ok(staging)
    }

    pub(crate) fn file_limit(&self, output_bytes: u64) -> u64 {
        self.limit.min(output_bytes)
    }

    fn promote(&self, staged: std::fs::ReadDir, limit: u64, alone: bool) {
        let mut kept: Vec<(SystemTime, PathBuf, u64)> = std::fs::read_dir(&self.accepted)
            .into_iter()
            .flatten()
            .flatten()
            .map(|entry| {
                let path = entry.path();
                let modified = entry
                    .metadata()
                    .and_then(|metadata| metadata.modified())
                    .unwrap_or(SystemTime::UNIX_EPOCH);
                let length = bytes(&path);
                (modified, path, length)
            })
            .collect();
        kept.sort();
        let mut total: u64 = kept.iter().map(|(_, _, length)| length).sum();
        for entry in staged.flatten() {
            let target = self.accepted.join(entry.file_name());
            let length = bytes(&entry.path());
            if length > limit {
                continue;
            }
            // A worker stages a key only when its open missed, so an accepted
            // image under the same key is damaged.
            let mut evict: Vec<usize> = kept
                .iter()
                .position(|(_, path, _)| *path == target)
                .into_iter()
                .collect();
            let mut freed: u64 = evict.iter().map(|i| kept[*i].2).sum();
            // Oldest first, and never an image this job promoted: those are
            // not in `kept`.
            for (i, (_, _, held)) in kept.iter().enumerate() {
                if total - freed + length <= limit {
                    break;
                }
                if !evict.contains(&i) {
                    evict.push(i);
                    freed += held;
                }
            }
            if total - freed + length > limit || (!evict.is_empty() && !alone) {
                continue;
            }
            evict.sort_unstable_by(|a, b| b.cmp(a));
            if evict
                .into_iter()
                .any(|i| std::fs::remove_dir_all(kept.remove(i).1).is_err())
            {
                return;
            }
            total -= freed;
            if std::fs::rename(entry.path(), &target).is_ok() {
                total += length;
            }
        }
    }
}
