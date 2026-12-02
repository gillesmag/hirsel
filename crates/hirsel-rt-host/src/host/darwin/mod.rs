//! Shared Darwin host mechanisms and macOS-only adapters.
#[cfg(target_os = "macos")]
pub mod exec;
#[cfg(target_os = "macos")]
pub(crate) mod exec_custody;
#[cfg(target_os = "macos")]
pub(crate) mod exec_trampoline;
pub mod file;
pub mod path;
#[cfg(feature = "prof")]
mod prof_sampler;
pub mod stat;
pub mod sync;
#[cfg(target_os = "macos")]
pub(crate) mod unix;

#[cfg(feature = "unit-check")]
pub const HOST_TARGET: hirsel_core_layout::Target = hirsel_core_layout::Target::Aarch64Darwin;
