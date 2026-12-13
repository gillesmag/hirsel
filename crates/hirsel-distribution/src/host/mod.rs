#[cfg(target_os = "macos")]
mod darwin;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
pub(crate) use darwin::{BASH_STARTUP, HOST, tagged_provenance};
#[cfg(target_os = "linux")]
pub(crate) use linux::{BASH_STARTUP, HOST, tagged_provenance};
