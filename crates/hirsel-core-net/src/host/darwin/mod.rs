#[cfg(target_os = "macos")]
pub(crate) mod image;
pub(crate) mod path;
#[cfg(target_os = "macos")]
pub(crate) mod spawn;
#[cfg(target_os = "macos")]
pub(crate) mod unix;
pub(crate) const RIGHTS_FLAGS: libc::c_int = 0;

pub(super) fn cloexec_pipe() -> std::io::Result<(std::os::fd::OwnedFd, std::os::fd::OwnedFd)> {
    use std::{
        fs::OpenOptions,
        os::{
            fd::{AsRawFd, FromRawFd, OwnedFd},
            unix::fs::OpenOptionsExt,
        },
    };

    // Darwin has no pipe2. Open a FIFO in a private directory with O_CLOEXEC on
    // each open, and remove its name before it can carry any rights.
    let scratch = tempfile::tempdir()?;
    let directory = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
        .open(scratch.path())?;
    let dirfd = directory.as_raw_fd();
    // SAFETY: the directory is live and the name has a terminating NUL.
    super::checked(unsafe { libc::mkfifoat(dirfd, c"rights".as_ptr(), 0o600) })?;
    let open = |access| {
        let flags = access | libc::O_CLOEXEC | libc::O_NOFOLLOW | libc::O_NONBLOCK;
        // SAFETY: the directory is live and openat receives a fixed name and valid flags.
        let fd = super::checked(unsafe { libc::openat(dirfd, c"rights".as_ptr(), flags) })?;
        // SAFETY: openat returned a new descriptor.
        Ok::<_, std::io::Error>(unsafe { OwnedFd::from_raw_fd(fd) })
    };
    let read = open(libc::O_RDONLY)?;
    let write = open(libc::O_WRONLY)?;
    // SAFETY: unlink the FIFO above, then restore blocking reads and writes.
    super::checked(unsafe { libc::unlinkat(dirfd, c"rights".as_ptr(), 0) })?;
    for fd in [&read, &write] {
        super::checked(unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_SETFL, 0) })?;
    }
    Ok((read, write))
}

pub fn prepare_pipe_write(write: &impl std::os::fd::AsRawFd) -> std::io::Result<()> {
    const F_SETNOSIGPIPE: libc::c_int = 73;
    // SAFETY: this suppresses SIGPIPE on the owned write descriptor.
    super::checked(unsafe { libc::fcntl(write.as_raw_fd(), F_SETNOSIGPIPE, 1) })?;
    Ok(())
}

/// The target this runtime runs on, as an Exec install record names it.
#[cfg(target_os = "macos")]
pub const HOST_TARGET: &str = "aarch64-apple-darwin";
#[cfg(all(target_os = "ios", not(target_abi = "sim")))]
pub const HOST_TARGET: &str = "aarch64-apple-ios";
#[cfg(all(target_os = "ios", target_abi = "sim"))]
pub const HOST_TARGET: &str = "aarch64-apple-ios-sim";
