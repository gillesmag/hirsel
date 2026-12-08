//! Publish a complete Place binding while preserving unrelated user files, and the
//! content-named kernels Place bindings share (invariant D).
use super::Error;
use hirsel_durable_publish::{durable_publish, sync_dir};
use rustix::fs::{CWD, RenameFlags, renameat_with};
use std::{
    collections::BTreeMap,
    fs::{self, File},
    io,
    path::Path,
};

pub(crate) fn place<K: AsRef<str>, V: AsRef<str>>(
    out: &Path,
    files: &BTreeMap<K, V>,
    optional: &[&str],
) -> Result<(), Error> {
    let parent = out
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    fs::create_dir_all(parent)?;
    let stage = tempfile::tempdir_in(parent)?;
    for (name, source) in files {
        let file = stage.path().join(name.as_ref());
        fs::create_dir_all(file.parent().unwrap())?;
        fs::write(file, source.as_ref())?;
    }
    // All Place publishers in this parent see the same inode across an exchange.
    let parent_dir = File::open(parent)?;
    parent_dir.lock()?;
    match durable_publish(stage.path(), out) {
        Ok(()) => return Ok(()),
        Err(e)
            if matches!(
                e.kind(),
                io::ErrorKind::DirectoryNotEmpty | io::ErrorKind::AlreadyExists
            ) => {}
        Err(e) => return Err(e.into()),
    }
    // Check the fixed inventory before replacing anything. Optional route files
    // may disappear when the last HTTP binding is removed.
    for name in files.keys().map(AsRef::as_ref) {
        if !optional.contains(&name)
            && !out.join(name).symlink_metadata().is_ok_and(|m| m.is_file())
        {
            return Err(format!(
                "{} does not contain a complete generated Place SDK",
                out.display()
            )
            .into());
        }
    }
    let mut directories = vec![out.to_owned()];
    while let Some(dir) = directories.pop() {
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            let path = entry.path();
            let relative = path.strip_prefix(out)?;
            let kind = entry.file_type()?;
            let staged = stage.path().join(relative);
            if kind.is_dir() && staged.is_dir() {
                directories.push(path);
            } else if !(kind.is_file()
                && (staged.is_file() || optional.iter().any(|old| relative == Path::new(old))))
            {
                return Err(format!("SDK output contains another file: {}", path.display()).into());
            }
        }
    }
    #[expect(
        clippy::disallowed_methods,
        reason = "durable exchange by hand: the refused durable_publish synced the stage; the parent is synced below"
    )]
    renameat_with(CWD, stage.path(), CWD, out, RenameFlags::EXCHANGE)?;
    // The old tree, now at the stage's name, is deleted only once the exchange is durable.
    sync_dir(parent)?;
    drop(stage);
    Ok(())
}

/// Publishes the content-named kernel `out` in `parent`. Two Place generations can
/// publish the same kernel at once: the loser checks that the winner's tree holds
/// these bytes and syncs `parent`, so it never names a kernel that is not yet durable.
pub(crate) fn kernel<K: AsRef<str>, V: AsRef<str>>(
    parent: &Path,
    out: &Path,
    files: &BTreeMap<K, V>,
) -> Result<(), Error> {
    fs::create_dir_all(parent)?;
    let staging = tempfile::tempdir_in(parent)?;
    for (path, contents) in files {
        let path = staging.path().join(path.as_ref());
        fs::create_dir_all(path.parent().unwrap())?;
        fs::write(path, contents.as_ref())?;
    }
    if let Err(error) = durable_publish(staging.path(), out) {
        if !files.iter().all(|(path, content)| {
            fs::read(out.join(path.as_ref()))
                .is_ok_and(|bytes| bytes == content.as_ref().as_bytes())
        }) {
            return Err(error.into());
        }
        sync_dir(parent)?;
    }
    Ok(())
}
