//! Host facts of the installer: the release host it was built for and the
//! shell startup file a host's bash reads for login shells.
#[cfg(target_os = "macos")]
mod darwin;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
pub(crate) use darwin::{BASH_STARTUP, HOST, LINUX_LOADER, tagged_provenance};
#[cfg(target_os = "linux")]
pub(crate) use linux::{BASH_STARTUP, HOST, LINUX_LOADER, tagged_provenance};
