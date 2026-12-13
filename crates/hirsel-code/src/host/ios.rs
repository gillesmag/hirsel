//! iOS: no slab. Every image is prelinked into the host image (PACK-5).

use super::Access;
use std::io;

#[cfg(target_os = "macos")]
pub(crate) const HOST_TARGET: hirsel_core_layout::Target =
    hirsel_core_layout::Target::Aarch64Darwin;
#[cfg(all(target_os = "ios", not(target_abi = "sim")))]
pub(crate) const HOST_TARGET: hirsel_core_layout::Target = hirsel_core_layout::Target::Aarch64Ios;
#[cfg(target_abi = "sim")]
pub(crate) const HOST_TARGET: hirsel_core_layout::Target =
    hirsel_core_layout::Target::Aarch64IosSim;

fn none<T>() -> io::Result<T> {
    Err(io::ErrorKind::Unsupported.into())
}

pub(crate) fn page() -> usize {
    16 << 10
}

pub(crate) fn register() -> io::Result<()> {
    none()
}

pub(crate) fn reserve(_bytes: usize) -> io::Result<(usize, usize)> {
    none()
}

pub(crate) fn release(_at: usize, _bytes: usize) {}

pub(crate) fn protect(_at: usize, _bytes: usize, _access: Access) -> io::Result<()> {
    none()
}

pub(crate) fn discard(_at: usize, _bytes: usize) {}

pub(crate) fn mappings(_rx: usize, _rw: usize, _bytes: usize) -> Option<(usize, usize)> {
    None
}

pub(crate) fn write(work: &mut dyn FnMut()) {
    work()
}

pub(crate) fn publish(_writer: usize, _at: usize, _bytes: usize) -> io::Result<()> {
    none()
}

#[cfg(test)]
pub(crate) fn slab() -> bool {
    false
}

#[cfg(test)]
pub(crate) const LIVE: &str = "";
#[cfg(test)]
pub(crate) const OPEN: &str = "";
#[cfg(test)]
pub(crate) const FAULT: i32 = libc::SIGBUS;

#[cfg(test)]
pub(crate) fn protection(_at: usize) -> String {
    String::new()
}

#[cfg(test)]
pub(crate) fn pc(
    _signal: libc::c_int,
    _info: *mut libc::siginfo_t,
    _context: *mut libc::c_void,
) -> usize {
    0
}
