//! Exclusive temporary names within an already granted directory.
use super::beneath;
use crate::provider::MKSTEMP;
use hirsel_rt_kernel::provider::{Buffer, Request};
use std::{
    ffi::CString,
    io,
    os::fd::OwnedFd,
    sync::atomic::{AtomicU64, Ordering::Relaxed},
};

pub const TEMP_ATTEMPTS: usize = 128;

/// # Safety
/// The request pins the prefix's initialized bytes.
pub(super) unsafe fn prefix(buffer: &Buffer) -> &[u8] {
    if buffer.len == 0 {
        &[]
    } else {
        // SAFETY: issue borrows the carrier's existing initialized bytes.
        unsafe { std::slice::from_raw_parts(buffer.data, buffer.len) }
    }
}

pub(super) fn valid_prefix(prefix: &[u8]) -> bool {
    // A nonempty suffix also makes dot and dotdot prefixes ordinary names.
    !prefix.contains(&b'/') && !prefix.contains(&0)
}

/// A `SimDir`'s names (`sim`) take their suffix from `sequence` alone.
pub(super) fn create(
    fd: i32,
    request: &mut Request,
    sequence: &AtomicU64,
    sim: bool,
) -> io::Result<OwnedFd> {
    let buffer = &mut request.buffer;
    // SAFETY: issue pins the initialized prefix.
    let prefix = unsafe { prefix(buffer) };
    if !valid_prefix(prefix) {
        return Err(io::Error::from_raw_os_error(libc::EACCES));
    }
    let counted = || Ok(u128::from(sequence.fetch_add(1, Relaxed)));
    let (opened, suffix) = match (request.operation == MKSTEMP, sim) {
        (true, false) => create_temp_file(fd, prefix, temp_entropy)?,
        (true, true) => create_temp_file(fd, prefix, counted)?,
        (false, _) => create_temp_dir(fd, prefix, sequence, sim)?,
    };
    append_temp_suffix(buffer, suffix.as_bytes());
    Ok(opened)
}

fn create_temp_dir(
    fd: i32,
    prefix: &[u8],
    sequence: &AtomicU64,
    sim: bool,
) -> io::Result<(OwnedFd, String)> {
    for _ in 0..TEMP_ATTEMPTS {
        let n = sequence.fetch_add(1, Relaxed);
        if n == u64::MAX {
            hirsel_rt_kernel::run_stop::stop_static(b"HostNames");
        }
        let suffix = if sim {
            format!("s{n:x}")
        } else {
            format!("h{:x}x{n:x}", std::process::id())
        };
        let mut name = prefix.to_vec();
        name.extend_from_slice(suffix.as_bytes());
        let name = CString::new(name)?;
        // SAFETY: the operation uses a single name in the granted directory.
        if unsafe { libc::mkdirat(fd, name.as_ptr(), 0o700) } < 0 {
            let error = io::Error::last_os_error();
            if error.raw_os_error() == Some(libc::EEXIST) {
                continue;
            }
            return Err(error);
        }
        match beneath(
            fd,
            name.as_bytes(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW,
        ) {
            Ok(opened) => return Ok((opened, suffix)),
            Err(error) => {
                // SAFETY: remove the empty directory just created, without following a link.
                unsafe { libc::unlinkat(fd, name.as_ptr(), libc::AT_REMOVEDIR) };
                return Err(error);
            }
        }
    }
    Err(io::Error::from_raw_os_error(libc::EAGAIN))
}

fn append_temp_suffix(buffer: &mut Buffer, suffix: &[u8]) {
    // SAFETY: entry checked 32 spare bytes, which both generators respect.
    unsafe {
        std::ptr::copy_nonoverlapping(suffix.as_ptr(), buffer.data.add(buffer.len), suffix.len());
    }
    buffer.len += suffix.len();
}

fn temp_entropy() -> io::Result<u128> {
    let mut bytes = [0; 16];
    super::random::fill(bytes.as_mut_ptr(), bytes.len(), 0)?;
    Ok(u128::from_ne_bytes(bytes))
}

pub fn create_temp_file(
    fd: i32,
    prefix: &[u8],
    mut entropy: impl FnMut() -> io::Result<u128>,
) -> io::Result<(OwnedFd, String)> {
    let mut name = prefix.to_vec();
    for _ in 0..TEMP_ATTEMPTS {
        let suffix = format!("{:032x}", entropy()?);
        name.truncate(prefix.len());
        name.extend_from_slice(suffix.as_bytes());
        match beneath(fd, &name, libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL) {
            Ok(file) => return Ok((file, suffix)),
            Err(error) if error.raw_os_error() == Some(libc::EEXIST) => {}
            Err(error) => return Err(error),
        }
    }
    Err(io::Error::from_raw_os_error(libc::EAGAIN))
}
