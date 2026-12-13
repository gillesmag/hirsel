//! `InstalledDir` slots: read-only directories beneath the installation root.

use super::{READ_ONLY_DIR_PREFIX, read_only_dir_path};

/// The payload of a read-only slot that names a directory beneath the
/// installation root (`InstalledDir`, launch.md "Installed directories"): this
/// marker, then the root-relative path. No path contains NUL, so the form is
/// told from a path by its tag.
pub const INSTALLED_DIR_MARKER: &str = "\0install:";

/// Why `path` cannot name a directory beneath an installation root: it must be
/// `.` or `/`-separated non-empty components, none `.` or `..`, never absolute
/// and without NUL.
pub fn installed_path_problem(path: &str) -> Option<&'static str> {
    if path == "." {
        return None;
    }
    if path.is_empty() {
        return Some("is empty");
    }
    if path.starts_with('/') {
        return Some("is absolute; an installed path is relative to the installation root");
    }
    if path.contains('\0') {
        return Some("contains NUL");
    }
    path.split('/').find_map(|component| match component {
        "" => Some("has an empty component"),
        "." | ".." => Some("leaves the installation through `.` or `..`"),
        _ => None,
    })
}

/// The read-only slot for `InstalledDir(path)`.
pub fn installed_dir_slot(path: &str) -> Result<String, String> {
    match installed_path_problem(path) {
        Some(why) => Err(format!("InstalledDir `{}` {why}", path.escape_default())),
        None => Ok(format!(
            "{READ_ONLY_DIR_PREFIX}{INSTALLED_DIR_MARKER}{path}"
        )),
    }
}

/// The root-relative path of an `InstalledDir` slot.
pub fn installed_dir_path(slot: &str) -> Option<&str> {
    read_only_dir_path(slot)?.strip_prefix(INSTALLED_DIR_MARKER)
}

/// A read-only slot as its grant writes it (`ReadOnlyDir=PATH` or
/// `InstalledDir=PATH`), for displays; `None` for a writable slot.
pub fn read_only_grant_display(slot: &str) -> Option<String> {
    let payload = read_only_dir_path(slot)?;
    Some(match payload.strip_prefix(INSTALLED_DIR_MARKER) {
        Some(path) => format!("InstalledDir={path}"),
        None => format!("ReadOnlyDir={payload}"),
    })
}
