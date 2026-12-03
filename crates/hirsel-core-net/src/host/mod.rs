//! Net's host seam: the socket, confined-path and executable-image mechanisms
//! that differ between host kernels, with one provider per host OS chosen at
//! compile time. Readiness has its own seam in `reactor`.

#[cfg(target_vendor = "apple")]
mod darwin;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_vendor = "apple")]
use darwin as provider;
#[cfg(target_os = "linux")]
use linux as provider;

pub(crate) use provider::{RIGHTS_FLAGS, prepare_pipe_write, udp};
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(crate) use provider::{image, unix as native_unix};

#[cfg(target_vendor = "apple")]
use darwin::path::open_beneath;
#[cfg(target_os = "linux")]
use linux::unix::open_beneath;

#[path = "unix_api.rs"]
pub mod unix;

pub mod ingress;

#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(crate) mod exec_image;
pub mod exec_api {
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    pub use super::exec_image::{ImagePin, PinnedImage, PinnedProfile};
}

/// The macOS provider's pinned Unix connect (`freeze`), which the runtime's
/// Darwin provider also uses for send-to; empty on Linux, whose runtime
/// resolves to the socket itself.
pub mod pinned {
    #[cfg(target_os = "macos")]
    pub use super::darwin::unix::{Frozen, freeze, socket_identity};
}

/// Shared macOS `posix_spawn` action and attribute ownership used by the
/// launcher and Exec provider; empty on non-macOS targets.
pub mod darwin_spawn {
    #[cfg(target_os = "macos")]
    pub use super::darwin::spawn::{Actions, Attributes, spawn};
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
mod launcher;
/// The Place's private channel to its launcher. An iOS app has no launcher,
/// so this is empty there.
pub mod launcher_api {
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    pub use super::launcher::*;
}

/// A pipe whose read end goes to the child and whose write end stays nonblocking.
pub fn secret_rights_pipe() -> std::io::Result<(std::os::fd::OwnedFd, std::os::fd::OwnedFd)> {
    use std::{
        io,
        os::fd::{AsRawFd, FromRawFd, OwnedFd},
    };
    let mut fds = [0; 2];
    // SAFETY: pipe initializes two descriptors, owned below.
    if unsafe { libc::pipe(fds.as_mut_ptr()) } == -1 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: both descriptors are fresh and owned here.
    let (read, write) = unsafe { (OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1])) };
    for fd in [&read, &write] {
        // SAFETY: fcntl only marks an owned descriptor.
        if unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC) } < 0 {
            return Err(io::Error::last_os_error());
        }
    }
    // SAFETY: this changes only the fresh pipe's write end.
    if unsafe { libc::fcntl(write.as_raw_fd(), libc::F_SETFL, libc::O_NONBLOCK) } < 0 {
        return Err(io::Error::last_os_error());
    }
    prepare_pipe_write(&write)?;
    Ok((read, write))
}

pub(crate) fn checked(result: i32) -> std::io::Result<i32> {
    if result < 0 {
        Err(std::io::Error::last_os_error())
    } else {
        Ok(result)
    }
}

/// Set a socket option that takes one native int.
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

/// Read a socket option that yields one native int.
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
