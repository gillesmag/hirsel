//! One supervisor-paired connection per attempt. No protocol auto-detection.
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
pub use linux::*;
