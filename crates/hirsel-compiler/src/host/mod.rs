//! What a worker process does to itself before it runs, per host.
use std::path::{Path, PathBuf};

#[cfg(target_os = "macos")]
mod darwin;
#[cfg(target_os = "linux")]
mod linux;

#[cfg(target_os = "macos")]
pub(crate) use darwin::*;
#[cfg(target_os = "linux")]
pub(crate) use linux::*;

/// Inputs to OS-level confinement for a `check_library` worker (`registry.md` §2).
pub(crate) struct ConfinementSpec<'a> {
    pub(crate) worker: &'a Path,
    pub(crate) scratch: &'a Path,
    /// The accepted package images (read-only) and this worker's staging
    /// directory (read-write), for a worker that uses them.
    pub(crate) images: Option<(&'a Path, &'a Path)>,
    pub(crate) cpu_seconds: u64,
    pub(crate) memory_bytes: u64,
    pub(crate) file_bytes: u64,
}

/// The installed toolchain prefix that holds `worker`, when it is one: the
/// worker's directory, the prefix of its `bin`, or the prefix of its
/// `libexec/hirsel`, as an installed compiler finds its own registration.
pub(crate) fn installed_toolchain_root(worker: &Path) -> std::io::Result<Option<PathBuf>> {
    let Some(parent) = worker.parent() else {
        return Ok(None);
    };
    let bin = parent
        .parent()
        .filter(|_| parent.file_name().is_some_and(|n| n == "bin"));
    let libexec = parent
        .ancestors()
        .nth(2)
        .filter(|_| parent.ends_with(hirsel_config_schema::install_layout::LIBEXEC));
    for root in std::iter::once(parent).chain(bin).chain(libexec) {
        if registered(root)? {
            return Ok(Some(root.to_path_buf()));
        }
    }
    Ok(None)
}

fn registered(root: &Path) -> std::io::Result<bool> {
    match std::fs::metadata(root.join("hirsel-core-toolchain.json")) {
        Ok(metadata) => Ok(metadata.is_file()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}
