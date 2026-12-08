use std::ffi::{CStr, CString};
use std::io;
use std::path::Path;

/// Rename `from` to `to` unless `to` exists, answering `AlreadyExists` then.
pub(super) fn rename_noreplace(from: &Path, to: &Path) -> io::Result<()> {
    let nul = |path: &Path| {
        CString::new(path.as_os_str().as_encoded_bytes())
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "path contains a NUL byte"))
    };
    let (from, to) = (nul(from)?, nul(to)?);
    rename(&from, &to)
}

#[cfg(target_os = "linux")]
fn rename(from: &CStr, to: &CStr) -> io::Result<()> {
    // SAFETY: both pointers name NUL-terminated strings that outlive the call.
    let rc = unsafe {
        libc::renameat2(
            libc::AT_FDCWD,
            from.as_ptr(),
            libc::AT_FDCWD,
            to.as_ptr(),
            libc::RENAME_NOREPLACE,
        )
    };
    if rc == 0 {
        return Ok(());
    }
    let error = io::Error::last_os_error();
    if error.raw_os_error() == Some(libc::EINVAL) {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            format!(
                "renameat2(RENAME_NOREPLACE) answered EINVAL: this filesystem has no no-replace rename, or the target lies inside the staged tree ({})",
                to.to_string_lossy()
            ),
        ));
    }
    Err(error)
}

#[cfg(target_os = "macos")]
fn rename(from: &CStr, to: &CStr) -> io::Result<()> {
    // SAFETY: both pointers name NUL-terminated strings that outlive the call.
    let rc = unsafe { libc::renamex_np(from.as_ptr(), to.as_ptr(), libc::RENAME_EXCL) };
    if rc == 0 {
        return Ok(());
    }
    let error = io::Error::last_os_error();
    if error.raw_os_error() == Some(libc::ENOTSUP) {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            format!(
                "renamex_np(RENAME_EXCL) answered ENOTSUP: this filesystem has no no-replace rename, or the target lies inside the staged tree ({})",
                to.to_string_lossy()
            ),
        ));
    }
    Err(error)
}
