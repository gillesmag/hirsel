//! Durable publication of a staged file or directory tree (invariant D).
//!
//! A name becomes visible only through [`durable_publish`] or [`durable_publish_new`]:
//! every staged file is `sync_all`ed, every staged directory is fsynced, the rename
//! happens, and the parent directory is fsynced. Whatever acknowledges the publication
//! (a Store flag, an event, a receipt, a printed path, an exit code) comes after the call
//! returns, so a reader may treat existence at `target` as validity.
use std::fs::{self, File};
use std::io;
use std::path::Path;

/// Publish `staged` at `target`, replacing whatever `target` names.
pub fn durable_publish(staged: &Path, target: &Path) -> io::Result<()> {
    sync_tree(staged)?;
    fs::rename(staged, target)?;
    sync_parents(staged, target)
}

/// Publish `staged` at `target` only if `target` does not exist; an existing `target`
/// answers `AlreadyExists` and leaves both names untouched.
pub fn durable_publish_new(staged: &Path, target: &Path) -> io::Result<()> {
    sync_tree(staged)?;
    crate::host::rename_noreplace(staged, target)?;
    sync_parents(staged, target)
}

/// Fsync a directory, making the names in it durable.
pub fn sync_dir(path: &Path) -> io::Result<()> {
    File::open(path)?.sync_all()
}

/// `sync_all` every regular file and fsync every directory under `path`, without
/// following symbolic links.
fn sync_tree(path: &Path) -> io::Result<()> {
    let meta = fs::symlink_metadata(path)?;
    if meta.is_dir() {
        for entry in fs::read_dir(path)? {
            sync_tree(&entry?.path())?;
        }
        sync_dir(path)
    } else if meta.is_file() {
        File::open(path)?.sync_all()
    } else {
        Ok(())
    }
}

fn sync_parents(staged: &Path, target: &Path) -> io::Result<()> {
    let target_parent = parent(target);
    sync_dir(target_parent)?;
    let staged_parent = parent(staged);
    if staged_parent != target_parent {
        sync_dir(staged_parent)?;
    }
    Ok(())
}

fn parent(path: &Path) -> &Path {
    match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    }
}
