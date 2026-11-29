//! Host-specific launcher code and driver test fixtures.
#[cfg(target_os = "macos")]
mod darwin;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(all(test, target_os = "macos"))]
pub(crate) use darwin::*;
#[cfg(target_os = "macos")]
pub(crate) use darwin::{HOST_TARGET, link_sdk, spawn as launch};
#[cfg(all(test, target_os = "linux"))]
pub(crate) use linux::*;
#[cfg(target_os = "linux")]
pub(crate) use linux::{HOST_TARGET, link_sdk, spawn as launch};

#[cfg(test)]
use std::path::PathBuf;

#[cfg(test)]
pub(crate) const LINUX_LIVE_PROFILING: bool = cfg!(target_os = "linux");

#[cfg(test)]
pub(crate) fn test_link() -> crate::native::Link {
    crate::native::Link::Driver(
        PathBuf::from(std::env::var_os("LLVM_SYS_231_PREFIX").unwrap()).join("bin/clang"),
    )
}

#[cfg(all(test, target_os = "linux"))]
#[path = "linux/lsp_test.rs"]
mod lsp_test;
#[cfg(all(test, target_os = "macos"))]
#[path = "darwin/lsp_test.rs"]
mod lsp_test;
#[cfg(test)]
pub(crate) use lsp_test::offline_editor;
