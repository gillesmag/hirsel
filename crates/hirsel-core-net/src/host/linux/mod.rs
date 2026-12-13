pub(crate) mod image;
pub(crate) mod unix;
pub(crate) const RIGHTS_FLAGS: libc::c_int = libc::MSG_CMSG_CLOEXEC;

pub(super) fn cloexec_pipe() -> std::io::Result<(std::os::fd::OwnedFd, std::os::fd::OwnedFd)> {
    use std::os::fd::{FromRawFd, OwnedFd};
    let mut ends = [0; 2];
    // SAFETY: pipe2 fills this array with two fresh descriptors.
    super::checked(unsafe { libc::pipe2(ends.as_mut_ptr(), libc::O_CLOEXEC) })?;
    // SAFETY: neither descriptor has another owner.
    Ok(unsafe { (OwnedFd::from_raw_fd(ends[0]), OwnedFd::from_raw_fd(ends[1])) })
}

pub fn prepare_pipe_write(_: &impl std::os::fd::AsRawFd) -> std::io::Result<()> {
    // On Linux the writer brings its own SIGPIPE policy: the `hirsel` CLI
    // ignores the signal, and a program's runtime masks it around each write.
    Ok(())
}

/// The target this runtime runs on, as an Exec install record names it.
#[cfg(target_arch = "x86_64")]
pub const HOST_TARGET: &str = "x86_64-unknown-linux-gnu";
#[cfg(target_arch = "aarch64")]
pub const HOST_TARGET: &str = "aarch64-unknown-linux-gnu";
