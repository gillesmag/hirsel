//! Confined opens and Unix socket naming on Linux: `openat2` resolves beneath
//! a directory without symlinks. A helper thread cloned without `CLONE_FS`
//! binds relative to the pinned directory, and a client reaches a pinned
//! endpoint through `/proc/self/fd`.
use std::{
    ffi::CStr,
    fs::File,
    io,
    os::{
        fd::{AsRawFd, BorrowedFd, FromRawFd, OwnedFd, RawFd},
        linux::fs::MetadataExt as _,
        unix::net::UnixStream,
    },
    sync::atomic::{AtomicI32, Ordering},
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

struct BindArgs {
    dir: RawFd,
    socket: RawFd,
    address: libc::sockaddr_un,
    len: libc::socklen_t,
    errno: AtomicI32,
}

#[cfg(target_arch = "x86_64")]
#[inline(always)]
unsafe fn raw_syscall3(nr: i64, a1: usize, a2: usize, a3: usize) -> isize {
    let ret: isize;
    // SAFETY: caller supplies a valid Linux x86_64 syscall number and arguments.
    unsafe {
        core::arch::asm!(
            "syscall",
            inlateout("rax") nr as isize => ret,
            in("rdi") a1,
            in("rsi") a2,
            in("rdx") a3,
            out("rcx") _,
            out("r11") _,
            options(nostack),
        );
    }
    ret
}

#[cfg(target_arch = "aarch64")]
#[inline(always)]
unsafe fn raw_syscall3(nr: i64, a1: usize, a2: usize, a3: usize) -> isize {
    let ret: isize;
    // SAFETY: caller supplies a valid Linux aarch64 syscall number and arguments.
    unsafe {
        core::arch::asm!(
            "svc #0",
            in("x8") nr,
            inlateout("x0") a1 as isize => ret,
            in("x1") a2,
            in("x2") a3,
            options(nostack),
        );
    }
    ret
}

extern "C" fn bind_worker(arg: *mut libc::c_void) -> libc::c_int {
    // SAFETY: `arg` points to a live `BindArgs` owned by the waiting caller,
    // all signals are masked on this thread, and raw syscalls do not touch TLS.
    unsafe {
        let args = &*arg.cast::<BindArgs>();
        let mut rc = raw_syscall3(libc::SYS_fchdir, args.dir as usize, 0, 0);
        if rc == 0 {
            loop {
                rc = raw_syscall3(
                    libc::SYS_bind,
                    args.socket as usize,
                    (&raw const args.address).addr(),
                    args.len as usize,
                );
                if rc != -(libc::EINTR as isize) {
                    break;
                }
            }
        }
        let errno = if rc < 0 { rc.wrapping_neg() as i32 } else { 0 };
        args.errno.store(errno, Ordering::Release);
    }
    0
}

/// Bind only the leaf, so even the longest socket name fits in sun_path.
/// A helper thread cloned without `CLONE_FS` shares the socket with the caller,
/// keeps a private cwd without calling `unshare`, and creates no child process.
/// Linux bind creates the final component exclusively, including against symlinks.
pub(crate) fn bind_in(socket: BorrowedFd<'_>, dir: BorrowedFd<'_>, leaf: &CStr) -> io::Result<()> {
    const { assert!(align_of::<u128>() >= 16) };
    let (address, len) = crate::unix::unix_address(leaf)?;
    let mut args = BindArgs {
        dir: dir.as_raw_fd(),
        socket: socket.as_raw_fd(),
        address,
        len,
        errno: AtomicI32::new(libc::EIO),
    };
    let mut stack = vec![0u128; 512];
    let ctid = AtomicI32::new(0);
    let flags = libc::CLONE_VM
        | libc::CLONE_FILES
        | libc::CLONE_SIGHAND
        | libc::CLONE_THREAD
        | libc::CLONE_PARENT_SETTID
        | libc::CLONE_CHILD_CLEARTID;
    // Block signals across clone so the helper thread inherits an all-blocked
    // mask and never runs a signal handler on its private stack without TLS.
    // SAFETY: `stack` and `args` remain live and pinned until `ctid` clears to 0.
    let (tid, clone_err) = unsafe {
        let mut all = std::mem::MaybeUninit::<libc::sigset_t>::uninit();
        let mut saved = std::mem::MaybeUninit::<libc::sigset_t>::uninit();
        libc::sigfillset(all.as_mut_ptr());
        libc::pthread_sigmask(libc::SIG_SETMASK, all.as_ptr(), saved.as_mut_ptr());
        let top = stack.as_mut_ptr().add(stack.len()).cast::<libc::c_void>();
        let ctid_ptr = ctid.as_ptr();
        let tid = libc::clone(
            bind_worker,
            top,
            flags,
            (&raw mut args).cast::<libc::c_void>(),
            ctid_ptr,
            std::ptr::null_mut::<libc::c_void>(),
            ctid_ptr,
        );
        let err = (tid < 0).then(io::Error::last_os_error);
        libc::pthread_sigmask(libc::SIG_SETMASK, saved.as_ptr(), std::ptr::null_mut());
        (tid, err)
    };
    if let Some(err) = clone_err {
        return Err(err);
    }
    while ctid.load(Ordering::Acquire) != 0 {
        // SAFETY: `ctid` is a live aligned 32-bit word; `CLONE_CHILD_CLEARTID`
        // wakes it with a non-private futex wake on thread exit.
        unsafe {
            libc::syscall(
                libc::SYS_futex,
                ctid.as_ptr(),
                libc::FUTEX_WAIT,
                tid,
                std::ptr::null::<libc::timespec>(),
                std::ptr::null::<u32>(),
                0u32,
            );
        }
    }
    match args.errno.load(Ordering::Acquire) {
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
