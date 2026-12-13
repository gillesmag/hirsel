//! Native UDP socket operations.

#[cfg(target_vendor = "apple")]
pub(crate) mod darwin;
#[cfg(target_os = "linux")]
pub(crate) mod linux;
pub(crate) mod tcp_info;
#[cfg(target_vendor = "apple")]
pub(crate) use darwin as udp;
#[cfg(target_os = "linux")]
pub(crate) use linux as udp;

pub(crate) use hirsel_core_net::prepare_pipe_write;
pub(crate) use udp::tcp_queue_bytes;

pub(crate) fn checked(result: i32) -> std::io::Result<i32> {
    if result < 0 {
        Err(std::io::Error::last_os_error())
    } else {
        Ok(result)
    }
}

pub(crate) fn set_option(
    fd: &impl std::os::fd::AsRawFd,
    level: i32,
    name: i32,
    value: i32,
) -> std::io::Result<()> {
    // SAFETY: the descriptor is live and the option reads one initialized int.
    checked(unsafe {
        libc::setsockopt(
            fd.as_raw_fd(),
            level,
            name,
            (&raw const value).cast(),
            size_of::<i32>() as _,
        )
    })?;
    Ok(())
}

pub(crate) fn get_option(
    fd: &impl std::os::fd::AsRawFd,
    level: i32,
    name: i32,
) -> std::io::Result<i32> {
    let mut value: i32 = 0;
    let mut len = size_of::<i32>() as libc::socklen_t;
    // SAFETY: the descriptor is live and the kernel writes at most `len` bytes into `value`.
    checked(unsafe {
        libc::getsockopt(
            fd.as_raw_fd(),
            level,
            name,
            (&raw mut value).cast(),
            &mut len,
        )
    })?;
    Ok(value)
}
