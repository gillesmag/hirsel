//! Confined opens and Unix socket naming on Linux: `openat2` resolves beneath
//! a directory without symlinks. A child binds relative to the pinned directory,
//! and a client reaches a pinned endpoint through `/proc/self/fd`.
use std::{
    ffi::CStr,
    fs::File,
    io::{self, Read, Write},
    os::{
        fd::{AsRawFd, BorrowedFd, FromRawFd, OwnedFd},
        linux::fs::MetadataExt as _,
        unix::net::UnixStream,
    },
};

/// A directory handle that grants lookups but no reads.
pub(crate) const DIRECTORY: i32 = libc::O_PATH | libc::O_DIRECTORY;

#[repr(C)]
struct OpenHow {
    flags: u64,
    mode: u64,
    resolve: u64,
}

pub(crate) fn open_beneath(root: BorrowedFd<'_>, path: &CStr, flags: i32) -> io::Result<OwnedFd> {
    let how = OpenHow {
        flags: (flags | libc::O_CLOEXEC) as u64,
        mode: 0,
        resolve: 0x08 | 0x04, // RESOLVE_BENEATH | RESOLVE_NO_SYMLINKS
    };
    // SAFETY: open_how and the C path are pinned for the resolved open.
    let fd = unsafe {
        libc::syscall(
            libc::SYS_openat2,
            root.as_raw_fd(),
            path.as_ptr(),
            &how,
            std::mem::size_of_val(&how),
        )
    };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the kernel returned an owned descriptor.
    Ok(unsafe { OwnedFd::from_raw_fd(fd as i32) })
}

/// Bind only the leaf, so even the longest socket name fits in sun_path.
/// The fork shares the socket with the caller but has a private cwd. Linux
/// bind creates the final component exclusively, including against symlinks.
pub(crate) fn bind_in(socket: BorrowedFd<'_>, dir: BorrowedFd<'_>, leaf: &CStr) -> io::Result<()> {
    let (mut result, mut report) = io::pipe()?;
    // SAFETY: the child only changes its cwd, binds the borrowed socket, writes
    // one errno to the pipe and exits without running destructors.
    let pid = unsafe { libc::fork() };
    if pid < 0 {
        return Err(io::Error::last_os_error());
    }
    if pid == 0 {
        // SAFETY: each descriptor is live in this child's own descriptor table.
        unsafe {
            let errno = if libc::fchdir(dir.as_raw_fd()) < 0 {
                *libc::__errno_location()
            } else {
                match crate::unix::bind_named(socket, leaf) {
                    Ok(()) => 0,
                    Err(error) => error.raw_os_error().unwrap_or(libc::EIO),
                }
            };
            // A single pipe write fits atomically. write_all retries EINTR.
            let reported = report.write_all(&errno.to_ne_bytes()).is_ok();
            libc::_exit(i32::from(!reported));
        }
    }
    drop(report);
    loop {
        let mut status = 0;
        // SAFETY: wait for just our helper. Its report fits in the empty pipe.
        if unsafe { libc::waitpid(pid, &mut status, 0) } >= 0 {
            if status != 0 {
                return Err(io::Error::other("Unix socket bind helper stopped"));
            }
            break;
        }
        let error = io::Error::last_os_error();
        if error.raw_os_error() == Some(libc::ECHILD) {
            // A process that ignores SIGCHLD auto-reaps the helper.
            break;
        }
        if error.kind() != io::ErrorKind::Interrupted {
            return Err(error);
        }
    }
    let mut bytes = [0; size_of::<i32>()];
    result.read_exact(&mut bytes)?;
    match i32::from_ne_bytes(bytes) {
        0 => Ok(()),
        errno => Err(io::Error::from_raw_os_error(errno)),
    }
}

/// Connect to the socket named `leaf` in `dir`, pinning the endpoint first so a
/// renamed or replaced entry cannot redirect the connection.
pub(crate) fn connect_pinned(dir: BorrowedFd<'_>, leaf: &CStr) -> io::Result<UnixStream> {
    let endpoint = open_beneath(dir, leaf, libc::O_PATH | libc::O_NOFOLLOW)?;
    if File::from(endpoint.try_clone()?).metadata()?.st_mode() & libc::S_IFMT != libc::S_IFSOCK {
        return Err(io::Error::other("the endpoint is not a socket"));
    }
    UnixStream::connect(format!("/proc/self/fd/{}", endpoint.as_raw_fd()))
}
