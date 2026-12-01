//! Runtime primitives that depend on the host kernel.
#[cfg(target_os = "linux")]
#[path = "clock_linux.rs"]
pub mod clock;
#[cfg(target_vendor = "apple")]
#[path = "clock_darwin.rs"]
pub mod clock;
pub mod envelope;
pub mod park;
#[cfg(target_os = "linux")]
#[path = "sys_linux.rs"]
pub mod sys;
#[cfg(target_vendor = "apple")]
#[path = "sys_darwin.rs"]
pub mod sys;
#[cfg(target_os = "linux")]
#[path = "warm_linux.rs"]
pub mod warm;
#[cfg(target_vendor = "apple")]
#[path = "warm_darwin.rs"]
pub mod warm;
use crate::heap::HostMemory;
use hirsel_core_ids::launch::Metadata;

/// The launch metadata of code this host runs natively.
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub fn native_metadata(target: &str, n_place: u64, describe: bool) -> Metadata {
    Metadata::native(target, n_place, describe)
}
#[cfg(target_os = "ios")]
pub fn native_metadata(target: &str, n_place: u64, describe: bool) -> Metadata {
    Metadata::source(target, n_place, describe)
}
#[cfg(target_os = "linux")]
#[path = "fault_linux.rs"]
pub(crate) mod fault;
#[cfg(target_vendor = "apple")]
#[path = "fault_darwin.rs"]
pub(crate) mod fault;
pub(crate) mod page_backing;

#[cfg(target_os = "linux")]
pub mod file_buffers;

/// Make the whole anonymous pages of `[start, start + bytes)` inaccessible
/// (`PROT_NONE`) so they no longer count against `RLIMIT_DATA` (`VmData`).
/// Callers discard resident pages first so RSS drops too. False if the host
/// refused the protection change, leaving the range safely mapped as before.
/// # Safety
/// The caller owns the range, which holds no live data.
#[cfg(target_os = "linux")]
#[inline]
pub(crate) unsafe fn decommit(start: usize, bytes: usize) -> bool {
    #[cfg(miri)]
    {
        let _ = (start, bytes);
        true
    }
    #[cfg(not(miri))]
    // SAFETY: per the contract.
    unsafe {
        libc::mprotect(
            std::ptr::without_provenance_mut(start),
            bytes,
            libc::PROT_NONE,
        ) == 0
    }
}

/// Replace `[start, start + bytes)` with a fresh `PROT_NONE` anonymous mapping,
/// releasing both physical pages and writable commitment.
/// # Safety
/// The caller owns the range, which holds no live data.
#[cfg(target_vendor = "apple")]
#[inline]
pub(crate) unsafe fn decommit(start: usize, bytes: usize) -> bool {
    // SAFETY: per the contract; the fixed mapping replaces only the caller's range.
    unsafe {
        libc::mmap(
            std::ptr::without_provenance_mut(start),
            bytes,
            libc::PROT_NONE,
            libc::MAP_PRIVATE | libc::MAP_ANON | libc::MAP_FIXED,
            -1,
            0,
        ) != libc::MAP_FAILED
    }
}

#[cfg(target_os = "linux")]
/// Return the whole anonymous private writable pages of `[start, start + bytes)`
/// to the host and keep the range mapped: its next reads are zero. False if
/// the host kept the pages as they were.
/// # Safety
/// The caller owns the range, which holds no live data.
#[inline]
pub unsafe fn discard(start: usize, bytes: usize) -> Result<bool, HostMemory> {
    #[cfg(miri)]
    {
        let _ = (start, bytes);
        Ok(true)
    }
    #[cfg(not(miri))]
    // SAFETY: per the contract.
    unsafe {
        Ok(libc::madvise(
            std::ptr::without_provenance_mut(start),
            bytes,
            libc::MADV_DONTNEED,
        ) == 0)
    }
}

#[cfg(target_vendor = "apple")]
/// Return the whole anonymous private writable pages of `[start, start + bytes)`
/// to the host and keep the range mapped: its next reads are zero. Darwin's
/// `MADV_DONTNEED` and `MADV_FREE` keep the pages resident and charged to the
/// process, so the range gets a fresh mapping in place. A refused mapping can
/// leave the range unmapped, so it stops the run.
/// # Safety
/// The caller owns the range, which holds no live data.
#[inline]
pub unsafe fn discard(start: usize, bytes: usize) -> Result<bool, HostMemory> {
    // SAFETY: per the contract; the fixed mapping replaces only the caller's range.
    let fresh = unsafe {
        libc::mmap(
            std::ptr::without_provenance_mut(start),
            bytes,
            libc::PROT_READ | libc::PROT_WRITE,
            libc::MAP_PRIVATE | libc::MAP_ANON | libc::MAP_FIXED,
            -1,
            0,
        )
    };
    if fresh == libc::MAP_FAILED {
        return Err(HostMemory);
    }
    Ok(true)
}

#[cfg(target_os = "linux")]
pub(crate) fn literal_file() -> std::io::Result<std::fs::File> {
    use std::os::fd::FromRawFd;
    // SAFETY: memfd_create returns a fresh descriptor on success.
    let fd = unsafe { libc::memfd_create(c"hirsel-literals".as_ptr(), libc::MFD_CLOEXEC) };
    if fd < 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(unsafe { std::fs::File::from_raw_fd(fd) })
}

#[cfg(target_vendor = "apple")]
pub(crate) fn literal_file() -> std::io::Result<std::fs::File> {
    use std::os::fd::BorrowedFd;
    // SAFETY: tmpfile creates an anonymous file. Duplicate its descriptor with
    // close-on-exec before fclose releases the stream's ownership.
    unsafe {
        let stream = libc::tmpfile();
        if stream.is_null() {
            return Err(std::io::Error::last_os_error());
        }
        let file = BorrowedFd::borrow_raw(libc::fileno(stream)).try_clone_to_owned();
        libc::fclose(stream);
        file.map(std::fs::File::from)
    }
}
