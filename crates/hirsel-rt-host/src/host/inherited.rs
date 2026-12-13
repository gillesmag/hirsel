//! Descriptor and image handoff used by standalone launchers.
#[cfg(target_os = "ios")]
use hirsel_rt_kernel::provider::{Request, Step};
#[cfg(target_os = "ios")]
use std::os::fd::OwnedFd;
use std::{io, os::unix::net::UnixStream};

#[cfg(any(target_os = "linux", target_os = "macos"))]
mod standalone;
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(crate) use super::unix_native::receive_operator;
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(crate) use standalone::{adopt_listener, receive_launch_image, receive_listener};

/// The desktop launcher's private channel between a hosted Hub and its Runner.
pub(crate) fn hub_places_pair() -> io::Result<(UnixStream, UnixStream)> {
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    return UnixStream::pair();
    #[cfg(target_os = "ios")]
    Err(io::ErrorKind::Unsupported.into())
}

#[cfg(target_os = "ios")]
pub(crate) unsafe fn receive_listener() -> io::Result<Option<OwnedFd>> {
    Ok(None)
}

#[cfg(target_os = "ios")]
pub(crate) unsafe fn receive_operator() -> io::Result<Option<crate::os::InheritedOperator>> {
    Ok(None)
}

#[cfg(target_os = "ios")]
pub(crate) unsafe fn adopt_listener(_: *mut Request, _: OwnedFd) -> Step {
    Step {
        outcome: crate::os_net::error(libc::ENOTSUP),
        ..Step::default()
    }
}

#[cfg(target_os = "ios")]
pub(crate) fn receive_launch_image() -> io::Result<Option<[u8; 32]>> {
    Ok(None)
}

#[cfg(all(feature = "unit-check", any(target_os = "linux", target_os = "macos")))]
pub use standalone::LISTEN_FD;
