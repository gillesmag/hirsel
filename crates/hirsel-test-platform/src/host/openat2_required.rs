//! Executed precondition for the exact tests that require the OS Dir provider's
//! confined opens: openat2 with RESOLVE_BENEATH on Linux, openat with
//! O_RESOLVE_BENEATH on Darwin. Linux answers `ENOSYS` without openat2; XNU may
//! ignore an unknown open flag, so on Darwin the probe also requires two
//! escapes to be refused.
use std::{
    ffi::{CStr, c_int},
    os::fd::{AsRawFd, FromRawFd},
};

/// A confined read-only open of `path` beneath `directory`, or -1 with errno.
#[cfg(target_os = "linux")]
fn open_beneath(directory: c_int, path: &CStr) -> c_int {
    use std::ffi::{c_char, c_long, c_void};
    #[repr(C)]
    struct OpenHow {
        flags: u64,
        mode: u64,
        resolve: u64,
    }
    unsafe extern "C" {
        fn syscall(number: c_long, ...) -> c_long;
    }
    let how = OpenHow {
        // O_RDONLY is zero on both supported Linux architectures. The existing
        // readable directory descriptor needs the same authority.
        flags: 0,
        mode: 0,
        resolve: 0x08 | 0x02,
    };
    // SAFETY: Linux x86-64/AArch64 syscall 437, pinned C pathname and open_how.
    unsafe {
        syscall(
            437 as c_long,
            directory,
            path.as_ptr() as *const c_char,
            &how as *const OpenHow as *const c_void,
            std::mem::size_of::<OpenHow>(),
        ) as c_int
    }
}

/// A confined read-only open of `path` beneath `directory`, or -1 with errno.
#[cfg(target_vendor = "apple")]
fn open_beneath(directory: c_int, path: &CStr) -> c_int {
    // macOS 26.4 SDK `sys/fcntl.h:128`; libc does not export it. This crate
    // states the value itself rather than depend on hirsel-core-ids.
    const O_RESOLVE_BENEATH: c_int = 0x1000;
    // SAFETY: a live directory descriptor and a pinned C pathname; `O_RDONLY` is zero.
    unsafe { libc::openat(directory, path.as_ptr(), O_RESOLVE_BENEATH) }
}

/// Darwin: a `..` path and a symlink that leave a directory must both be
/// refused, so a host that ignores `O_RESOLVE_BENEATH` fails here, not in an
/// escape law.
#[cfg(target_vendor = "apple")]
fn require_escapes_refused() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    struct Scratch(std::path::PathBuf);
    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let scratch = Scratch(std::env::temp_dir().join(format!(
        "hirsel-beneath-probe-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    )));
    let inner = scratch.0.join("inner");
    std::fs::create_dir_all(&inner).expect("confined-open precondition: create probe directory");
    std::os::unix::fs::symlink("..", inner.join("out"))
        .expect("confined-open precondition: create escaping symlink");
    let directory =
        std::fs::File::open(&inner).expect("confined-open precondition: open probe directory");
    for escape in [c"../inner", c"out"] {
        let fd = open_beneath(directory.as_raw_fd(), escape);
        let error = std::io::Error::last_os_error();
        if fd >= 0 {
            // SAFETY: a successful open transfers exactly one new descriptor.
            drop(unsafe { std::fs::File::from_raw_fd(fd) });
        }
        assert!(
            fd < 0 && error.raw_os_error() == Some(libc::ENOTCAPABLE),
            "requires the host to refuse an escape under openat with O_RESOLVE_BENEATH: opening {escape:?} beneath a probe directory {}; this host does not confine the open, so these tests cannot run on it",
            if fd >= 0 {
                "succeeded".to_owned()
            } else {
                error.to_string()
            }
        );
    }
}

pub fn require() {
    let directory =
        std::fs::File::open(".").expect("confined-open precondition: open test directory");
    let fd = open_beneath(directory.as_raw_fd(), c".");
    assert!(
        fd >= 0,
        "requires the host's confined open beneath a directory (openat2 with RESOLVE_BENEATH, or openat with O_RESOLVE_BENEATH): this host/sandbox returned {}; these tests must execute on a capable host, never skip or use a weaker open",
        std::io::Error::last_os_error()
    );
    // SAFETY: a successful open transfers exactly one new descriptor.
    drop(unsafe { std::fs::File::from_raw_fd(fd) });
    #[cfg(target_vendor = "apple")]
    require_escapes_refused();
}
