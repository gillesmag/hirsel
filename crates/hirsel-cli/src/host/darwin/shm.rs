//! macOS memory for telemetry sink regions (launch.md "The Telemetry Unit").
use std::fs::File;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};

/// An unlinked POSIX shared memory object of `bytes`.
pub(crate) fn shared_memory(bytes: u64) -> io::Result<OwnedFd> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let name = std::ffi::CString::new(format!(
        "/hirsel-telemetry-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ))
    .expect("no NUL");
    // SAFETY: shm_open reads one NUL-terminated name.
    let raw = unsafe {
        libc::shm_open(
            name.as_ptr(),
            libc::O_RDWR | libc::O_CREAT | libc::O_EXCL,
            0o600 as libc::c_uint,
        )
    };
    if raw < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the descriptor is fresh and owned; the name is ours.
    let fd = unsafe {
        libc::shm_unlink(name.as_ptr());
        OwnedFd::from_raw_fd(raw)
    };
    // SAFETY: fcntl on an owned descriptor.
    if unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC) } < 0 {
        return Err(io::Error::last_os_error());
    }
    File::from(fd.try_clone()?).set_len(bytes)?;
    Ok(fd)
}
