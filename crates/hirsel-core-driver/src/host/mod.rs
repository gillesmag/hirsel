//! Host-specific launcher code and driver test fixtures.
#[cfg(target_os = "macos")]
mod darwin;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(all(test, target_os = "macos"))]
pub(crate) use darwin::*;
#[cfg(target_os = "macos")]
pub use darwin::{HOST_TARGET, link_sdk, process_fd_count, process_resident_bytes};
#[cfg(all(test, target_os = "linux"))]
pub(crate) use linux::*;
#[cfg(target_os = "linux")]
pub use linux::{HOST_TARGET, link_sdk, process_fd_count, process_resident_bytes};

#[cfg(target_os = "linux")]
pub(crate) use linux::current_process_pss;

#[cfg(target_os = "macos")]
pub(crate) fn current_process_pss() -> (Option<u64>, Option<u64>) {
    (None, None)
}

#[cfg(test)]
pub(crate) const LINUX_LIVE_PROFILING: bool = cfg!(target_os = "linux");
