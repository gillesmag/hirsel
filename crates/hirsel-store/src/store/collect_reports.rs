//! Report custody is independent of the evictable test pass cache.
use super::{Usage, allocated, hex, hold, unlink};
use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

pub(super) const DIRECTORY: &str = "test-reports";
const STAGED: &str = ".staged-";

/// Locks the invocation's report until all its paths have been handed back.
pub struct TestReport {
    path: PathBuf,
    _active: File,
}

impl TestReport {
    pub fn begin(cache: &Path) -> io::Result<Self> {
        let root = std::path::absolute(cache)?;
        let parent = root
            .parent()
            .ok_or_else(|| io::Error::other("expected a test cache directory"))?;
        fs::create_dir_all(parent)?;
        // An ordinary cache clean cannot move the root during report creation.
        let _store = hold(&root)?;
        create_private(&root)?;
        private_directory(&root)?;
        let reports = root.join(DIRECTORY);
        create_private(&reports)?;
        let directory = private_directory(&reports)?;
        crate::store::lock(&directory, libc::LOCK_EX)?;
        // A tape is not durable unless the parent names are durable too.
        File::open(parent)?.sync_all()?;
        File::open(&root)?.sync_all()?;
        let mut random = [0u8; 16];
        ring::rand::SecureRandom::fill(&ring::rand::SystemRandom::new(), &mut random)
            .map_err(|_| io::Error::other("could not generate a test report ID"))?;
        let id: String = random.iter().map(|byte| format!("{byte:02x}")).collect();
        let path = reports.join(&id);
        let staged = reports.join(format!("{STAGED}{id}"));
        DirBuilder::new().mode(0o700).create(&staged)?;
        let active = private_directory(&staged)?;
        crate::store::lock(&active, libc::LOCK_EX)?;
        hirsel_durable_publish::durable_publish_new(&staged, &path)?;
        Ok(Self {
            path,
            _active: active,
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

fn create_private(path: &Path) -> io::Result<()> {
    match DirBuilder::new().mode(0o700).create(path) {
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Ok(()),
        result => result,
    }
}

fn private_directory(path: &Path) -> io::Result<File> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
        .open(path)?;
    let meta = file.metadata()?;
    // SAFETY: geteuid takes no arguments.
    if meta.uid() != unsafe { libc::geteuid() } || meta.mode() & 0o077 != 0 {
        return Err(io::Error::other(format!(
            "{} is not an owner-private directory",
            path.display()
        )));
    }
    Ok(file)
}

#[derive(Default)]
pub struct ReportCollection {
    pub removed: Usage,
    pub active: Usage,
}

/// Only explicit report GC releases the immutable tapes. A crashed process
/// leaves the directory and files but not its lock.
pub fn gc_test_reports(root: &Path) -> io::Result<ReportCollection> {
    let parent = root.join(DIRECTORY);
    let directory = match private_directory(&parent) {
        Ok(directory) => directory,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Ok(ReportCollection::default());
        }
        Err(error) => return Err(error),
    };
    private_directory(root)?;
    crate::store::lock(&directory, libc::LOCK_EX)?;
    let mut result = ReportCollection::default();
    for entry in fs::read_dir(parent)? {
        let entry = entry?;
        let name = entry.file_name();
        if !name
            .to_str()
            .is_some_and(|name| hex(name.strip_prefix(STAGED).unwrap_or(name), 32))
            || !entry.file_type()?.is_dir()
        {
            continue;
        }
        let path = entry.path();
        let active = private_directory(&path)?;
        let bytes = allocated(&path)?;
        let usage = if crate::store::lock(&active, libc::LOCK_EX | libc::LOCK_NB)? {
            if !unlink(&path)? {
                continue;
            }
            &mut result.removed
        } else {
            &mut result.active
        };
        usage.entries += 1;
        usage.bytes += bytes;
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_explicit_collection_releases_an_inactive_report() {
        let temporary = tempfile::tempdir().unwrap();
        let root = temporary.path().join("cache");
        let active = TestReport::begin(&root).unwrap();
        let tape = active.path().join("0.tape");
        let bytes = [42; 8192];
        fs::write(&tape, bytes).unwrap();
        let finished = TestReport::begin(&root).unwrap();
        let abandoned = finished.path().join(".tape-unpublished");
        fs::create_dir(&abandoned).unwrap();
        fs::write(abandoned.join("recording"), bytes).unwrap();
        drop(finished);

        let normal = super::super::gc(&root, 1, 1).unwrap();
        assert!(normal.protected_reports >= 2 * bytes.len() as u64);
        assert!(normal.over_capacity >= normal.protected_reports - 1);
        super::super::clean(&root).unwrap();
        assert_eq!(fs::read(&tape).unwrap(), bytes);
        assert!(abandoned.is_dir());

        let during = std::thread::scope(|scope| {
            scope
                .spawn(|| gc_test_reports(&root).unwrap())
                .join()
                .unwrap()
        });
        assert_eq!(during.active.entries, 1);
        assert!(during.active.bytes >= bytes.len() as u64);
        assert_eq!(during.removed.entries, 1);
        assert!(during.removed.bytes >= bytes.len() as u64);
        assert!(!abandoned.exists());
        assert_eq!(fs::read(&tape).unwrap(), bytes);
        drop(active);
        assert!(tape.is_file());
        let after = gc_test_reports(&root).unwrap();
        assert_eq!(after.removed.entries, 1);
        assert_eq!(after.active.entries, 0);
        assert!(!tape.exists());
    }
}
