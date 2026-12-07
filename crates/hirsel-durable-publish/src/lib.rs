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

mod host;

#[cfg(test)]
hirsel_guard::install!();
#[cfg(test)]
mod tests;

/// Publish `staged` at `target`, replacing a file, symbolic link or empty directory
/// there. A non-empty directory at `target` refuses (`DirectoryNotEmpty`, or
/// `AlreadyExists` on some hosts) after `staged` is synced and leaves both names;
/// a caller that replaces a tree exchanges the two by hand, syncs the parent, and
/// only then deletes the old tree.
pub fn durable_publish(staged: &Path, target: &Path) -> io::Result<()> {
    sync_tree(staged)?;
    fs::rename(staged, target)?;
    sync_parents(staged, target)
}

/// Publish `staged` at `target` only if `target` does not exist. An existing `target`
/// answers `AlreadyExists` and leaves both names untouched, after its parent is synced:
/// the loser of a creation race may then use `target`, which the winner may not have
/// made durable yet.
///
/// A filesystem without a no-replace rename (Linux `renameat2(RENAME_NOREPLACE)`
/// answering EINVAL, Darwin `renamex_np(RENAME_EXCL)` answering ENOTSUP) is refused with
/// `Unsupported`, naming the missing operation. There is no `link` + `unlink` fallback:
/// it would need `linkat`, which confined workers' syscall filters leave out, and it
/// would be a second publication path with its own crash states.
pub fn durable_publish_new(staged: &Path, target: &Path) -> io::Result<()> {
    sync_tree(staged)?;
    match crate::host::rename_noreplace(staged, target) {
        Ok(()) => sync_parents(staged, target),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            sync_dir(parent(target))?;
            Err(error)
        }
        Err(error) => Err(error),
    }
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
