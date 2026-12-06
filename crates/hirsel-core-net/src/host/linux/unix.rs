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

/// Clone a `CLONE_THREAD` helper that shares the caller's memory, descriptors
/// and signal handlers but not its fs state, and run it entirely in assembly:
/// `fchdir(dir)`, then `bind(socket, address, len)` retried on EINTR, then store
/// the errno (0 on success) in `*errno` and `exit`. No Rust, libc or sanitizer
/// code runs on the helper, so no interceptor or TLS user ever sees it.
/// Returns the clone syscall result in the caller: the helper tid or `-errno`.
///
/// # Safety
/// Every pointer must stay valid until the kernel clears `*ctid` to 0 on exit,
/// `stack_top` must be the top of a private mapping, and every signal must be
/// blocked on the calling thread so the helper starts with a full mask.
#[cfg(target_arch = "x86_64")]
unsafe fn clone_bind_helper(
    stack_top: *mut u8,
    ctid: *mut i32,
    dir: RawFd,
    socket: RawFd,
    address: *const libc::sockaddr_un,
    len: libc::socklen_t,
    errno: *mut i32,
) -> isize {
    let ret: isize;
    // SAFETY: the caller upholds the contract above; the helper path never
    // returns into Rust, and the caller's path clobbers only rax, rcx and r11.
    unsafe {
        core::arch::asm!(
            "syscall",
            "test rax, rax",
            "jnz 5f",
            "mov eax, {fchdir}",
            "mov rdi, r12",
            "syscall",
            "test rax, rax",
            "jnz 4f",
            "3:",
            "mov eax, {bind}",
            "mov rdi, r13",
            "mov rsi, r14",
            "mov rdx, r15",
            "syscall",
            "cmp rax, -{eintr}",
            "je 3b",
            "4:",
            "neg eax",
            "mov dword ptr [r9], eax",
            "mov eax, {exit}",
            "xor edi, edi",
            "syscall",
            "ud2",
            "5:",
            fchdir = const libc::SYS_fchdir,
            bind = const libc::SYS_bind,
            exit = const libc::SYS_exit,
            eintr = const libc::EINTR,
            inlateout("rax") libc::SYS_clone as isize => ret,
            in("rdi") HELPER_FLAGS,
            in("rsi") stack_top,
            in("rdx") ctid,
            in("r10") ctid,
            in("r8") 0usize,
            in("r9") errno,
            in("r12") dir as isize,
            in("r13") socket as isize,
            in("r14") address,
            in("r15") len as usize,
            lateout("rcx") _,
            lateout("r11") _,
            options(nostack),
        );
    }
    ret
}

/// See the x86_64 version. aarch64 `clone` takes `(flags, stack, ptid, tls, ctid)`.
#[cfg(target_arch = "aarch64")]
unsafe fn clone_bind_helper(
    stack_top: *mut u8,
    ctid: *mut i32,
    dir: RawFd,
    socket: RawFd,
    address: *const libc::sockaddr_un,
    len: libc::socklen_t,
    errno: *mut i32,
) -> isize {
    let ret: isize;
    // SAFETY: the caller upholds the contract above; the helper path never
    // returns into Rust, and the caller's path clobbers only x0.
    unsafe {
        core::arch::asm!(
            "svc #0",
            "cbnz x0, 5f",
            "mov x0, x9",
            "mov x8, #{fchdir}",
            "svc #0",
            "cbnz x0, 4f",
            "3:",
            "mov x0, x10",
            "mov x1, x11",
            "mov x2, x12",
            "mov x8, #{bind}",
            "svc #0",
            "cmn x0, #{eintr}",
            "b.eq 3b",
            "4:",
            "neg w0, w0",
            "str w0, [x13]",
            "mov x0, #0",
            "mov x8, #{exit}",
            "svc #0",
            "brk #0",
            "5:",
            fchdir = const libc::SYS_fchdir,
            bind = const libc::SYS_bind,
            exit = const libc::SYS_exit,
            eintr = const libc::EINTR,
            in("x8") libc::SYS_clone,
            inlateout("x0") HELPER_FLAGS => ret,
            in("x1") stack_top,
            in("x2") ctid,
            in("x3") 0usize,
            in("x4") ctid,
            in("x9") dir as isize,
            in("x10") socket as isize,
            in("x11") address,
            in("x12") len as usize,
            in("x13") errno,
            options(nostack),
        );
    }
    ret
}

/// Set this thread's signal mask with the raw syscall, so every signal,
/// including the ones glibc's `pthread_sigmask` reserves, is covered.
fn set_signal_mask(mask: &u64, saved: Option<&mut u64>) {
    let saved = saved.map_or(std::ptr::null_mut(), std::ptr::from_mut);
    // SAFETY: both masks are live 8-byte kernel sigsets.
    let rc = unsafe {
        libc::syscall(
            libc::SYS_rt_sigprocmask,
            libc::SIG_SETMASK,
            std::ptr::from_ref(mask),
            saved,
            size_of::<u64>(),
        )
    };
    assert_eq!(rc, 0, "rt_sigprocmask refused a valid mask");
}

/// Bind only the leaf, so even the longest socket name fits in sun_path.
/// A helper thread cloned without `CLONE_FS` shares the socket with the caller,
/// keeps a private cwd without calling `unshare`, and creates no child process.
/// Linux bind creates the final component exclusively, including against symlinks.
/// The call returns once the kernel has cleared the helper's tid word; its tid
/// can still be listed in `/proc/self/task` briefly after that.
pub(crate) fn bind_in(socket: BorrowedFd<'_>, dir: BorrowedFd<'_>, leaf: &CStr) -> io::Result<()> {
    let (address, len) = crate::unix::unix_address(leaf)?;
    // SAFETY: sysconf has no preconditions.
    let page = unsafe { libc::sysconf(libc::_SC_PAGESIZE) } as usize;
    let size = page + HELPER_STACK;
    // SAFETY: a fresh anonymous mapping; the lowest page stays PROT_NONE as a guard.
    let base = unsafe {
        libc::mmap(
            std::ptr::null_mut(),
            size,
            libc::PROT_NONE,
            libc::MAP_PRIVATE | libc::MAP_ANONYMOUS | libc::MAP_STACK,
            -1,
            0,
        )
    };
    if base == libc::MAP_FAILED {
        return Err(io::Error::last_os_error());
    }
    let stack = Mapping { base, size };
    // SAFETY: the range above the guard page lies inside the mapping.
    if unsafe {
        libc::mprotect(
            base.cast::<u8>().add(page).cast(),
            HELPER_STACK,
            libc::PROT_READ | libc::PROT_WRITE,
        )
    } < 0
    {
        return Err(io::Error::last_os_error());
    }
    let errno = AtomicI32::new(0);
    let ctid = AtomicI32::new(0);
    // Block every signal across clone so the helper inherits a full mask.
    let mut saved = 0u64;
    set_signal_mask(&!0, Some(&mut saved));
    // SAFETY: the mapping, address, errno and ctid outlive the helper, which
    // the wait below observes exiting; all signals are blocked here.
    let tid = unsafe {
        clone_bind_helper(
            base.cast::<u8>().add(size),
            ctid.as_ptr(),
            dir.as_raw_fd(),
            socket.as_raw_fd(),
            &raw const address,
            len,
            errno.as_ptr(),
        )
    };
    set_signal_mask(&saved, None);
    if tid < 0 {
        return Err(io::Error::from_raw_os_error(tid.wrapping_neg() as i32));
    }
    while ctid.load(Ordering::Acquire) != 0 {
        // SAFETY: `ctid` is a live aligned 32-bit word; `CLONE_CHILD_CLEARTID`
        // wakes it with a non-private futex wake on thread exit.
        unsafe {
            libc::syscall(
                libc::SYS_futex,
                ctid.as_ptr(),
                libc::FUTEX_WAIT,
                tid as i32,
                std::ptr::null::<libc::timespec>(),
                std::ptr::null::<u32>(),
                0u32,
            );
        }
    }
    drop(stack);
    match errno.load(Ordering::Acquire) {
        0 => Ok(()),
        errno => Err(io::Error::from_raw_os_error(errno)),
    }
}

/// A thread in this process sharing memory, descriptors and signal handlers,
/// but not fs state; the kernel clears and wakes the tid word on exit.
const HELPER_FLAGS: usize = (libc::CLONE_VM
    | libc::CLONE_FILES
    | libc::CLONE_SIGHAND
    | libc::CLONE_THREAD
    | libc::CLONE_PARENT_SETTID
    | libc::CLONE_CHILD_CLEARTID) as usize;

/// Usable stack above the guard page. The helper runs only syscalls.
const HELPER_STACK: usize = 8 << 10;

struct Mapping {
    base: *mut libc::c_void,
    size: usize,
}

impl Drop for Mapping {
    fn drop(&mut self) {
        // SAFETY: this owns the whole mapping, and no helper is still running on it.
        unsafe { libc::munmap(self.base, self.size) };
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
