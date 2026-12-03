#[cfg(any(target_os = "linux", target_os = "macos"))]
mod launcher;
pub mod pool;
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub use launcher::*;

#[cfg(target_os = "linux")]
const RIGHTS_FLAGS: libc::c_int = libc::MSG_CMSG_CLOEXEC;
#[cfg(target_os = "macos")]
const RIGHTS_FLAGS: libc::c_int = 0;
