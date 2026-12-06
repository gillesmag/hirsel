pub(crate) mod image;
pub(crate) mod udp;
pub(crate) mod unix;
pub(crate) const RIGHTS_FLAGS: libc::c_int = libc::MSG_CMSG_CLOEXEC;

pub(crate) fn prepare_pipe_write(_: &impl std::os::fd::AsRawFd) -> std::io::Result<()> {
    // On Linux the writer brings its own SIGPIPE policy: the `hirsel` CLI
    // ignores the signal, and a program's runtime masks it around each write.
    Ok(())
}
