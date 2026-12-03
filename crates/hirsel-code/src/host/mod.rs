//! How this host reserves, protects, writes and publishes code pages.
#[cfg(target_os = "ios")]
mod ios;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;

#[cfg(target_os = "ios")]
pub(crate) use ios::*;
#[cfg(target_os = "linux")]
pub(crate) use linux::*;
#[cfg(target_os = "macos")]
pub(crate) use macos::*;
#[cfg(target_os = "linux")]
mod slab_linux;
#[cfg(target_os = "linux")]
pub use slab_linux::{install_slab, set_slab_process_name};

/// A slab image runs only on a Linux host (Gavel CS-3).
#[cfg(not(target_os = "linux"))]
pub fn install_slab(
    _image: &hirsel_mod::slab::Image,
    _resolve: impl FnMut(&str) -> Option<usize>,
) -> Result<usize, String> {
    Err("a slab image runs only on a Linux host".into())
}

#[cfg(not(target_os = "linux"))]
pub fn set_slab_process_name(_path: &std::path::Path) {}

/// What a run of slab pages allows.
#[derive(Clone, Copy)]
pub(crate) enum Access {
    None,
    /// A data run that is being filled.
    Write,
    /// A published data run.
    Read,
}
