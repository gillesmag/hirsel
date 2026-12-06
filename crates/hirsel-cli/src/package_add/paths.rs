//! Spelling and locating the paths `hirsel add` writes.

use super::Failure;
use hirsel_host_tools::fd_path;
use hirsel_pkg::package_content::Id;
use hirsel_pkg::package_files::{open_directory, walk};
use hirsel_pkg::package_manifest::SourceLocation;
use hirsel_pkg::package_workspace::{Member, Workspace, archive_path, identity};
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::{fs, fs::File, io, os::fd::AsRawFd};

pub(crate) fn stage(
    directory: &File,
    name: &str,
    contents: &[u8],
) -> io::Result<tempfile::NamedTempFile> {
    let parent = fd_path(directory)?;
    let mut temp = tempfile::NamedTempFile::new_in(&parent)?;
    match fs::symlink_metadata(parent.join(name)) {
        Ok(metadata) if metadata.is_file() => {
            temp.as_file().set_permissions(fs::Permissions::from_mode(
                metadata.permissions().mode() & 0o777,
            ))?;
        }
        Ok(_) => {
            return Err(io::Error::other(format!(
                "{name} is not a regular directory entry"
            )));
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    temp.write_all(contents)?;
    temp.as_file().sync_all()?;
    if name == hirsel_pkg::package_lock::NAME {
        hirsel_pkg::package_store::trace_work(
            || serde_json::json!({"lock_payload_bytes": contents.len(), "lock_file_syncs": 1}),
        );
    }
    Ok(temp)
}

/// Publish a file `stage` wrote as `name` in `directory` (invariant D), answering its
/// open handle.
pub(crate) fn publish_staged(
    temp: tempfile::NamedTempFile,
    directory: &File,
    name: &str,
) -> io::Result<File> {
    let (file, staged) = temp.into_parts();
    hirsel_host_tools::durable_publish(&staged, &fd_path(directory)?.join(name))?;
    staged.keep()?;
    if name == hirsel_pkg::package_lock::NAME {
        hirsel_pkg::package_store::trace_work(
            || serde_json::json!({"lock_replacements": 1, "lock_directory_syncs": 1}),
        );
    }
    Ok(file)
}

/// `to` spelled relative to `from`; both are workspace-relative directories.
pub(crate) fn relative_to(from: &Path, to: &Path) -> String {
    let common = from
        .components()
        .zip(to.components())
        .take_while(|(left, right)| left == right)
        .count();
    let mut parts = vec![".."; from.components().count() - common];
    let tail: Vec<_> = to.components().skip(common).collect();
    parts.extend(tail.iter().map(|part| {
        part.as_os_str()
            .to_str()
            .expect("workspace paths are UTF-8")
    }));
    if parts.is_empty() {
        ".".into()
    } else {
        parts.join("/")
    }
}

/// The member a directory argument names, matched by directory identity as discovery does.
pub(super) fn find_member<'a>(
    workspace: &'a Workspace,
    cwd: &Path,
    path: &str,
) -> Result<(&'a Id, &'a Member), Failure> {
    let refuse = || -> Failure {
        super::options::refused(&format!("{path} is not a member of this workspace"))
    };
    let typed = Path::new(path);
    let (from, rest) = if typed.is_absolute() {
        (
            PathBuf::new(),
            typed
                .strip_prefix(&workspace.directory)
                .map_err(|_| refuse())?
                .to_path_buf(),
        )
    } else {
        (
            cwd.strip_prefix(&workspace.directory)?.to_path_buf(),
            typed.to_path_buf(),
        )
    };
    let mut components = Vec::new();
    for component in from.iter().chain(rest.iter()) {
        match component.to_str().ok_or_else(refuse)? {
            "" | "." | "/" => {}
            ".." => {
                components.pop().ok_or_else(refuse)?;
            }
            normal => components.push(normal),
        }
    }
    let wanted = identity(
        &walk(&workspace.root, Path::new(&components.join("/")))
            .and_then(|file| file.directory())
            .map_err(|_| refuse())?,
    )?;
    for (id, member) in &workspace.members {
        let dir = walk(&workspace.root, &member.directory).and_then(|file| file.directory());
        if let Ok(dir) = dir
            && identity(&dir)? == wanted
        {
            return Ok((id, member));
        }
    }
    Err(refuse())
}

/// The lock's spelling of a source declared in the root manifest.
pub(super) fn root_relative(source: &SourceLocation) -> Option<SourceLocation> {
    match source {
        SourceLocation::Archive(path) => {
            archive_path(Path::new(""), path).map(SourceLocation::Archive)
        }
        url => Some(url.clone()),
    }
}

pub(crate) fn lock_scope(cwd: &Path) -> Result<File, Failure> {
    lock_scope_for(cwd, false)
}

pub(crate) fn lock_scope_for(cwd: &Path, tolerant: bool) -> Result<File, Failure> {
    let root = if tolerant {
        Workspace::scope_tolerant(cwd)?
    } else {
        Workspace::scope(cwd)?
    };
    let scope = open_directory(&fd_path(&root)?)?;
    loop {
        // SAFETY: scope is a live, readable descriptor for the workspace root.
        if unsafe { libc::flock(scope.as_raw_fd(), libc::LOCK_EX) } == 0 {
            return Ok(scope);
        }
        let error = io::Error::last_os_error();
        if error.kind() != io::ErrorKind::Interrupted {
            return Err(error.into());
        }
    }
}
