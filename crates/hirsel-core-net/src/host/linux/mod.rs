pub(crate) mod image;
pub(crate) mod udp;
pub(crate) mod unix;
pub(crate) const RIGHTS_FLAGS: libc::c_int = libc::MSG_CMSG_CLOEXEC;
