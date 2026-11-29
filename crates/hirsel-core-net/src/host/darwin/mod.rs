#[cfg(target_os = "macos")]
pub(crate) mod image;
pub(crate) mod path;
pub(crate) mod udp;
#[cfg(target_os = "macos")]
pub(crate) mod unix;
pub(crate) const RIGHTS_FLAGS: libc::c_int = 0;
