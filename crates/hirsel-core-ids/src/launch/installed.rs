use super::{READ_ONLY_DIR_PREFIX, read_only_dir_path};

/// NUL prefix distinguishes tagged slots from host paths, which never contain NUL.
pub const INSTALLED_DIR_MARKER: &str = "\0install:";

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

pub fn installed_dir_slot(path: &str) -> Result<String, String> {
    match installed_path_problem(path) {
        Some(why) => Err(format!("InstalledDir `{}` {why}", path.escape_default())),
        None => Ok(format!(
            "{READ_ONLY_DIR_PREFIX}{INSTALLED_DIR_MARKER}{path}"
        )),
    }
}

pub fn installed_dir_path(slot: &str) -> Option<&str> {
    read_only_dir_path(slot)?.strip_prefix(INSTALLED_DIR_MARKER)
}

pub fn read_only_grant_display(slot: &str) -> Option<String> {
    let payload = read_only_dir_path(slot)?;
    Some(match payload.strip_prefix(INSTALLED_DIR_MARKER) {
        Some(path) => format!("InstalledDir={path}"),
        None => format!("ReadOnlyDir={payload}"),
    })
}
