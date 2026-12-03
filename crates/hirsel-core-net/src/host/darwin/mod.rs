#[cfg(target_os = "macos")]
pub(crate) mod image;
pub(crate) mod path;
#[cfg(target_os = "macos")]
pub(crate) mod spawn;
pub(crate) mod udp;
#[cfg(target_os = "macos")]
pub(crate) mod unix;
pub(crate) const RIGHTS_FLAGS: libc::c_int = 0;

pub(crate) fn prepare_pipe_write(write: &impl std::os::fd::AsRawFd) -> std::io::Result<()> {
    const F_SETNOSIGPIPE: libc::c_int = 73;
    // SAFETY: this suppresses SIGPIPE on the owned write descriptor.
    super::checked(unsafe { libc::fcntl(write.as_raw_fd(), F_SETNOSIGPIPE, 1) })?;
    Ok(())
}
