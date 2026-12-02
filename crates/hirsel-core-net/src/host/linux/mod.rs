pub(crate) mod image;
pub(crate) mod udp;
pub(crate) mod unix;
pub(crate) const RIGHTS_FLAGS: libc::c_int = libc::MSG_CMSG_CLOEXEC;

pub(crate) fn prepare_pipe_write(_: &impl std::os::fd::AsRawFd) -> std::io::Result<()> {
    // The writer masks SIGPIPE around each write on Linux.
    Ok(())
}
