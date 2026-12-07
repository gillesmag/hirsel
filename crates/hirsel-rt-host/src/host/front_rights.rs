//! Replacement Front descriptors on a dedicated child's private lifecycle stream.
use std::{io, os::fd::OwnedFd};

#[cfg(any(target_os = "linux", target_os = "macos"))]
use hirsel_core_net::resolver::{FRONT_REATTACH, FRONT_REATTACH_ENV, receive_stream};
#[cfg(any(target_os = "linux", target_os = "macos"))]
use std::{os::unix::net::UnixStream, sync::Mutex};

#[derive(Default)]
pub(crate) struct FrontRights {
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    allowed: bool,
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    stream: Mutex<Option<UnixStream>>,
}

impl FrontRights {
    pub(crate) fn from_launcher() -> Self {
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        {
            let parent = std::env::var(FRONT_REATTACH_ENV)
                .ok()
                .and_then(|text| text.parse::<libc::pid_t>().ok());
            // SAFETY: this reads the current process's parent and owns no descriptor.
            Self {
                allowed: parent == Some(unsafe { libc::getppid() }),
                ..Self::default()
            }
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        Self::default()
    }

    pub(crate) fn capture(&self, control: Option<&OwnedFd>) -> io::Result<()> {
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        if self.allowed
            && let Some(control) = control
        {
            *self
                .stream
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) =
                Some(UnixStream::from(control.try_clone()?));
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        let _ = control;
        Ok(())
    }

    pub(crate) fn receive(&self) -> io::Result<OwnedFd> {
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        {
            let rights = self
                .stream
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let rights = rights.as_ref().ok_or(io::ErrorKind::PermissionDenied)?;
            let (service, stream) = receive_stream(rights)?;
            if service != FRONT_REATTACH {
                return Err(io::ErrorKind::InvalidData.into());
            }
            stream.set_nonblocking(true)?;
            Ok(stream.into())
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        Err(io::ErrorKind::PermissionDenied.into())
    }
}
