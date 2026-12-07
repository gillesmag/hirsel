#[cfg(target_os = "macos")]
mod darwin;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
pub use darwin::*;
#[cfg(target_os = "linux")]
pub use linux::*;

use std::ffi::OsStr;
use std::fs::{self, DirBuilder};
use std::io;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

/// Refuse a running image that cannot locate an installation on disk.
pub fn require_named_compiler(executable: &Path) -> io::Result<()> {
    if !compiler_path_is_named(executable)? {
        return Err(anonymous_compiler());
    }
    Ok(())
}

fn anonymous_compiler() -> io::Error {
    io::Error::new(
        io::ErrorKind::Unsupported,
        "compiler was launched from an anonymous file with no install prefix",
    )
}

/// A timestamp on the host monotonic clock, shared by local processes.
pub fn monotonic_ns() -> io::Result<u64> {
    let mut now = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: clock_gettime writes one timespec to this pointer.
    if unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut now) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(now.tv_sec as u64 * 1_000_000_000 + now.tv_nsec as u64)
}

/// Resolve a program path, searching the given PATH for a bare name.
pub fn find_program(program: &Path, search: &OsStr) -> io::Result<PathBuf> {
    find_program_path(program, search)?.canonicalize()
}

/// Select the path a program is invoked through, retaining its final symlink.
pub fn find_program_path(program: &Path, search: &OsStr) -> io::Result<PathBuf> {
    if program.components().count() > 1 || program.is_absolute() {
        return std::path::absolute(program);
    }
    std::env::split_paths(search)
        .map(|directory| directory.join(program))
        .find(|candidate| {
            candidate.is_file()
                && candidate
                    .metadata()
                    .is_ok_and(|m| m.permissions().mode() & 0o111 != 0)
        })
        .map(std::path::absolute)
        .transpose()?
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                format!("program {} is not on PATH", program.display()),
            )
        })
}

fn check_runtime_directory(path: &Path, uid: libc::uid_t) -> io::Result<()> {
    let meta = fs::symlink_metadata(path)?;
    if meta.is_dir() && meta.uid() == uid && meta.mode() & 0o077 == 0 {
        return Ok(());
    }
    Err(io::Error::new(
        io::ErrorKind::PermissionDenied,
        format!("{} is not a directory private to this user", path.display()),
    ))
}

/// True when a private per-user runtime root is available (`XDG_RUNTIME_DIR`
/// or the host OS's private per-user runtime directory), without falling back
/// to `/tmp`.
pub fn has_private_runtime_directory() -> bool {
    // SAFETY: geteuid does not borrow any memory and cannot fail.
    let uid = unsafe { libc::geteuid() };
    std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .is_some()
        || runtime_root(uid).is_some_and(|path| check_runtime_directory(&path, uid).is_ok())
}

/// Resolve and create a private runtime directory for a Hirsel service.
/// A relative override is ignored so the result never depends on the cwd.
pub fn runtime_directory(name: &str) -> io::Result<PathBuf> {
    // SAFETY: geteuid does not borrow any memory and cannot fail.
    let uid = unsafe { libc::geteuid() };
    let root = std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| runtime_root(uid).filter(|path| check_runtime_directory(path, uid).is_ok()));
    let path = match root {
        Some(root) => root.join(name),
        None => Path::new("/tmp").join(format!("{name}-{uid}")),
    };
    DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&path)?;
    check_runtime_directory(&path, uid)?;
    Ok(path)
}

/// Which count a Linux clock reading belongs to: a boot id (a UUID) and a
/// time namespace (`time:[inode]`). Anything else is no clock. Darwin names
/// its count without a namespace (`boot_clock_identity`).
pub fn clock_identity(boot: Option<&str>, namespace: Option<&str>) -> Option<String> {
    let boot = boot?.trim();
    let uuid = boot.len() == 36
        && boot.char_indices().all(|(at, c)| {
            if matches!(at, 8 | 13 | 18 | 23) {
                c == '-'
            } else {
                c.is_ascii_hexdigit()
            }
        });
    let inode = namespace?.strip_prefix("time:[")?.strip_suffix(']')?;
    let namespace = !inode.is_empty() && inode.bytes().all(|b| b.is_ascii_digit());
    (uuid && namespace).then(|| format!("{boot} time:[{inode}]"))
}
