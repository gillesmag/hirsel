//! Linux memory for telemetry sink regions (launch.md "The Telemetry Unit").
use std::fs::File;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};

/// An unnamed shared memory object of `bytes`, which cannot grow or shrink on Linux.
pub(crate) fn shared_memory(bytes: u64) -> io::Result<OwnedFd> {
    // SAFETY: memfd_create reads one NUL-terminated name.
    let raw = unsafe {
        libc::memfd_create(
            c"hirsel-telemetry".as_ptr(),
            libc::MFD_CLOEXEC | libc::MFD_ALLOW_SEALING,
        )
    };
    if raw < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the descriptor is fresh and owned.
    let fd = unsafe { OwnedFd::from_raw_fd(raw) };
    File::from(fd.try_clone()?).set_len(bytes)?;
    let seals = libc::F_SEAL_GROW | libc::F_SEAL_SHRINK | libc::F_SEAL_SEAL;
    // SAFETY: fcntl on an owned descriptor.
    if unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_ADD_SEALS, seals) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(fd)
}
