//! Darwin confined opens. The kernel enforces O_RESOLVE_BENEATH.
use std::{
    ffi::CStr,
    io,
    os::fd::{AsRawFd, BorrowedFd, FromRawFd, OwnedFd},
};

use hirsel_core_ids::darwin_abi::O_RESOLVE_BENEATH;

/// The kernel's name for an open file (`F_GETPATH` keeps `realpath$DARWIN_EXTSN`
/// out of the runtime's imports).
pub(crate) fn real_path(file: &std::fs::File) -> io::Result<std::ffi::CString> {
    let mut buffer = [0u8; libc::MAXPATHLEN as usize];
    // SAFETY: F_GETPATH writes at most MAXPATHLEN bytes, NUL included.
    if unsafe { libc::fcntl(file.as_raw_fd(), libc::F_GETPATH, buffer.as_mut_ptr()) } < 0 {
        return Err(io::Error::last_os_error());
    }
    let path = CStr::from_bytes_until_nul(&buffer).map_err(|_| io::ErrorKind::InvalidData)?;
    Ok(path.to_owned())
}
/// A directory handle that grants lookups but no reads.
#[cfg(target_os = "macos")]
pub(crate) const DIRECTORY: i32 = libc::O_SEARCH | libc::O_DIRECTORY;

pub(crate) fn open_beneath(root: BorrowedFd<'_>, path: &CStr, flags: i32) -> io::Result<OwnedFd> {
    let flags = flags | libc::O_CLOEXEC | O_RESOLVE_BENEATH | libc::O_NOFOLLOW_ANY;
    // SAFETY: the C path is live for the call; a success transfers a descriptor.
    let fd = unsafe { libc::openat(root.as_raw_fd(), path.as_ptr(), flags, 0) };
    if fd < 0 {
        let error = io::Error::last_os_error();
        return Err(match error.raw_os_error() {
            Some(libc::ENOTCAPABLE) => io::Error::from_raw_os_error(libc::EXDEV),
            _ => error,
        });
    }
    // SAFETY: openat returned an owned descriptor.
    Ok(unsafe { OwnedFd::from_raw_fd(fd) })
}
