//! Host-specific launcher code and driver test fixtures.
#[cfg(target_os = "macos")]
mod darwin;
pub(crate) mod linker_rusage;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(all(any(test, feature = "native-test-fixtures"), target_os = "macos"))]
pub(crate) use darwin::*;
#[cfg(target_os = "macos")]
pub use darwin::{HOST_TARGET, link_sdk, process_fd_count, process_resident_bytes};
#[cfg(all(any(test, feature = "native-test-fixtures"), target_os = "linux"))]
pub(crate) use linux::*;
#[cfg(target_os = "linux")]
pub use linux::{HOST_TARGET, link_sdk, process_fd_count, process_resident_bytes};

#[cfg(target_os = "linux")]
pub(crate) use linux::current_process_pss;
#[cfg(all(feature = "mimalloc", target_os = "linux"))]
pub(crate) use linux::limit_region;

/// Darwin's limit is already one arena, which `hirsel-guard` reserves; a
/// second would let the process past it.
#[cfg(all(feature = "mimalloc", target_os = "macos"))]
pub(crate) fn limit_region() {}

#[cfg(target_os = "macos")]
pub(crate) fn current_process_pss() -> (Option<u64>, Option<u64>) {
    (None, None)
}

#[cfg(any(test, feature = "native-test-fixtures"))]
pub const LINUX_LIVE_PROFILING: bool = cfg!(target_os = "linux");

#[cfg(feature = "native-test-fixtures")]
pub(crate) mod testing {
    pub use super::LINUX_LIVE_PROFILING;
    #[cfg(target_os = "macos")]
    pub use super::darwin::{child_code_range, child_descriptors, child_maps, child_memory_hits};
    #[cfg(target_os = "linux")]
    pub use super::linux::{child_code_range, child_descriptors, child_maps, child_memory_hits};
}
