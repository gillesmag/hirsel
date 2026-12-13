//! Small host calls on Linux: errno, notices, sockets, peer credentials,
//! randomness, a retry timer and the parent-death arm.
use std::{
    io,
    os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd},
};

/// Raise the soft descriptor limit at startup if the host permits it.
#[inline]
pub fn raise_fd_limit() {
    let mut limit = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    // SAFETY: limit is writable storage for one rlimit.
    if unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &raw mut limit) } == 0
        && limit.rlim_cur < limit.rlim_max
    {
        limit.rlim_cur = limit.rlim_max;
        // SAFETY: limit is initialized and leaves the hard limit unchanged.
        unsafe { libc::setrlimit(libc::RLIMIT_NOFILE, &raw const limit) };
    }
}

/// This thread's errno.
#[inline(always)]
pub fn errno() -> *mut libc::c_int {
    // SAFETY: the location is this thread's own errno.
    unsafe { libc::__errno_location() }
}

/// The value of a terminal's special character that is switched off (glibc's
/// `_POSIX_VDISABLE`, which the libc crate does not name on Linux).
pub const VDISABLE: libc::cc_t = 0;

/// A one-way wakeup a writer posts and one reader takes: an eventfd, whose
/// single descriptor is both ends.
pub struct Notice(OwnedFd);

impl Notice {
    /// `nonblocking` makes [`take`] on an empty notice fail with EAGAIN.
    #[inline]
    pub fn new(nonblocking: bool) -> io::Result<Self> {
        let flags = libc::EFD_CLOEXEC | if nonblocking { libc::EFD_NONBLOCK } else { 0 };
        // SAFETY: eventfd either returns an owned fd or signals a host error.
        let fd = unsafe { libc::eventfd(0, flags) };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: a fresh descriptor.
        Ok(Self(unsafe { OwnedFd::from_raw_fd(fd) }))
    }

    #[inline]
    pub fn reader(&self) -> RawFd {
        self.0.as_raw_fd()
    }

    #[inline]
    pub fn writer(&self) -> RawFd {
        self.0.as_raw_fd()
    }
}

/// Post one wakeup to a notice's writer: one async-signal-safe write. A full
/// counter is already readable, so a failed post loses nothing.
#[inline]
pub fn post(writer: RawFd) -> isize {
    // SAFETY: eight readable bytes for this one write.
    unsafe { libc::write(writer, 1u64.to_ne_bytes().as_ptr().cast(), 8) }
}

/// Take every posted wakeup from a notice's reader.
#[inline]
pub fn take(reader: RawFd) -> isize {
    let mut count = 0u64;
    // SAFETY: count holds the eventfd's eight bytes.
    unsafe { libc::read(reader, (&raw mut count).cast(), 8) }
}

/// A close-on-exec, nonblocking socket, or -1 with errno.
#[inline]
pub fn socket(domain: libc::c_int, kind: libc::c_int) -> isize {
    // SAFETY: success returns one fresh descriptor.
    unsafe { libc::socket(domain, kind | libc::SOCK_CLOEXEC | libc::SOCK_NONBLOCK, 0) as isize }
}

/// Accept one close-on-exec, nonblocking connection, or -1 with errno.
///
/// # Safety
/// `address` and `len` are null or a writable address and its length.
#[inline]
pub unsafe fn accept(fd: RawFd, address: *mut libc::sockaddr, len: *mut libc::socklen_t) -> isize {
    // SAFETY: by the contract.
    unsafe { libc::accept4(fd, address, len, libc::SOCK_CLOEXEC | libc::SOCK_NONBLOCK) as isize }
}

/// Errors `accept(2)` passes through from one queued connection, to be treated like
/// `EAGAIN`: the new socket's pending network errors and a firewall's `EPERM`.
pub const ACCEPT_PENDING_ERRORS: &[i32] = &[
    libc::ENETDOWN,
    libc::ENOPROTOOPT,
    libc::EHOSTDOWN,
    libc::ENONET,
    libc::EHOSTUNREACH,
    libc::EOPNOTSUPP,
    libc::ENETUNREACH,
    libc::EPERM,
];

/// The socket option naming a socket's protocol, where the host has one.
pub const PROTOCOL: Option<libc::c_int> = Some(libc::SO_PROTOCOL);

/// Whether the socket `fd` is listening.
#[inline]
pub fn listening(fd: RawFd) -> io::Result<bool> {
    let mut value: libc::c_int = 0;
    let mut len = size_of::<libc::c_int>() as libc::socklen_t;
    // SAFETY: value and len are live and sized for the option.
    let rc = unsafe {
        libc::getsockopt(
            fd,
            libc::SOL_SOCKET,
            libc::SO_ACCEPTCONN,
            (&raw mut value).cast(),
            &mut len,
        )
    };
    if rc < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(value == 1)
    }
}

/// The address family of the socket `fd`.
#[inline]
pub fn socket_domain(fd: RawFd) -> io::Result<libc::c_int> {
    let mut value: libc::c_int = 0;
    let mut len = size_of::<libc::c_int>() as libc::socklen_t;
    // SAFETY: value and len are live and sized for the option.
    let rc = unsafe {
        libc::getsockopt(
            fd,
            libc::SOL_SOCKET,
            libc::SO_DOMAIN,
            (&raw mut value).cast(),
            &mut len,
        )
    };
    if rc < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(value)
    }
}

/// Receive one packet from the datagram socket `fd` into `room` bytes at
/// `data`, cutting a longer one. Returns the packet's whole length, or -1
/// with errno.
///
/// # Safety
/// `data` is writable for `room` bytes, or `room` is 0.
#[inline]
pub unsafe fn receive_packet(fd: RawFd, data: *mut u8, room: usize) -> isize {
    let mut iov = libc::iovec {
        iov_base: data.cast(),
        iov_len: room,
    };
    // SAFETY: integer/pointer-only header. There is no address or control area.
    let mut msg: libc::msghdr = unsafe { std::mem::zeroed() };
    msg.msg_iov = &mut iov;
    msg.msg_iovlen = 1;
    // SAFETY: by the contract. With MSG_TRUNC the result is the whole length.
    unsafe { libc::recvmsg(fd, &mut msg, libc::MSG_TRUNC) }
}

/// The UID of the process at the other end of a connected Unix stream.
#[inline]
pub fn peer_uid(fd: RawFd) -> Option<u32> {
    let mut cred = libc::ucred {
        pid: 0,
        uid: 0,
        gid: 0,
    };
    let mut len = size_of::<libc::ucred>() as libc::socklen_t;
    // SAFETY: cred and len are live, sized for SO_PEERCRED.
    let rc = unsafe {
        libc::getsockopt(
            fd,
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            (&raw mut cred).cast(),
            &mut len,
        )
    };
    (rc == 0).then_some(cred.uid)
}

/// The poll bit for a peer that shut down its sending half.
pub const PEER_CLOSED: libc::c_short = libc::POLLRDHUP;

/// A [`random`] flag: fail with EAGAIN rather than wait for the pool.
pub const RANDOM_NOWAIT: u32 = libc::GRND_NONBLOCK;

/// Fill a prefix of `len` bytes at `data` from the kernel's pool, returning
/// its length, or -1 with errno.
///
/// # Safety
/// `data` is writable for `len` bytes.
#[inline]
pub unsafe fn random(data: *mut u8, len: usize, flags: u32) -> isize {
    // SAFETY: by the contract.
    unsafe { libc::getrandom(data.cast(), len, flags) as isize }
}

/// A descriptor that turns readable every millisecond until [`tick`].
#[inline]
pub fn timer() -> io::Result<OwnedFd> {
    // SAFETY: success returns one fresh descriptor.
    let raw = unsafe {
        libc::timerfd_create(
            libc::CLOCK_MONOTONIC,
            libc::TFD_CLOEXEC | libc::TFD_NONBLOCK,
        )
    };
    if raw < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: a fresh descriptor uniquely owned here.
    let timer = unsafe { OwnedFd::from_raw_fd(raw) };
    let interval = libc::timespec {
        tv_sec: 0,
        tv_nsec: 1_000_000,
    };
    let spec = libc::itimerspec {
        it_interval: interval,
        it_value: interval,
    };
    // SAFETY: a live timerfd and a valid spec.
    if unsafe { libc::timerfd_settime(raw, 0, &spec, std::ptr::null_mut()) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(timer)
}

/// Consume a [`timer`]'s expirations.
#[inline]
pub fn tick(fd: RawFd) -> isize {
    let mut count = 0u64;
    // SAFETY: a live timerfd and its exact eight-byte result slot.
    unsafe { libc::read(fd, (&raw mut count).cast(), size_of::<u64>()) }
}

/// Die with the parent `expected`: the kernel kills this process when its
/// parent exits. Fails with ESRCH when the parent is already gone.
#[inline]
pub fn exit_with_parent(expected: libc::pid_t) -> io::Result<()> {
    // SAFETY: these calls take no memory arguments and affect only this process.
    unsafe {
        if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL, 0, 0, 0) == -1 {
            return Err(io::Error::last_os_error());
        }
        if libc::getppid() != expected {
            return Err(io::Error::from_raw_os_error(libc::ESRCH));
        }
    }
    Ok(())
}

/// This thread's kernel thread id.
#[cfg(feature = "prof")]
#[inline]
pub fn thread_id() -> u64 {
    // SAFETY: gettid has no operands.
    unsafe { libc::syscall(libc::SYS_gettid) as u64 }
}

/// This thread's stack as `(lowest address, one past the highest)`.
#[inline]
pub fn stack_bounds() -> Option<(usize, usize)> {
    // SAFETY: pthread attributes are initialized by pthread_getattr_np and
    // destroyed once.
    unsafe {
        let mut attributes = std::mem::MaybeUninit::<libc::pthread_attr_t>::uninit();
        if libc::pthread_getattr_np(libc::pthread_self(), attributes.as_mut_ptr()) != 0 {
            return None;
        }
        let mut attributes = attributes.assume_init();
        let mut address = std::ptr::null_mut();
        let mut size = 0;
        let result = libc::pthread_attr_getstack(&attributes, &mut address, &mut size);
        libc::pthread_attr_destroy(&mut attributes);
        (result == 0).then(|| (address.addr(), address.addr() + size))
    }
}

pub fn is_initial_thread() -> bool {
    // SAFETY: both syscalls query the calling thread or its process.
    unsafe { libc::syscall(libc::SYS_gettid) == libc::c_long::from(libc::getpid()) }
}

#[cfg(feature = "record")]
/// Run this thread only on time other threads leave: the idle scheduling
/// class. Best effort; a refusal leaves normal priority.
#[inline]
pub fn background_thread() {
    let idle = libc::sched_param { sched_priority: 0 };
    // SAFETY: plain syscall on the calling thread with a valid parameter.
    unsafe { libc::sched_setscheduler(0, libc::SCHED_IDLE, &idle) };
}

/// The bytes a new UDP socket's two kernel queues start with: the host's
/// default receive and send sizes, or `None` when neither source answers.
/// On older kernels a network namespace other than the host's (a
/// container's) has no `net.core.{r,w}mem_default` files, so the sizes
/// then come from a fresh socket, whose SO_RCVBUF and SO_SNDBUF report each
/// default doubled (socket(7)).
#[inline]
pub fn udp_queue_bytes() -> Option<(u64, u64)> {
    let size = |name| {
        std::fs::read_to_string(format!("/proc/sys/net/core/{name}"))
            .ok()
            .and_then(|n| n.trim().parse::<u64>().ok())
    };
    match (size("rmem_default"), size("wmem_default")) {
        (Some(receive), Some(send)) => Some((receive, send)),
        _ => probed_udp_queue_bytes(),
    }
}

fn probed_udp_queue_bytes() -> Option<(u64, u64)> {
    // SAFETY: plain socket syscall; the descriptor is owned below.
    let fd = unsafe { libc::socket(libc::AF_INET, libc::SOCK_DGRAM | libc::SOCK_CLOEXEC, 0) };
    if fd < 0 {
        return None;
    }
    // SAFETY: fd was just returned by socket and nothing else owns it.
    let socket = unsafe { OwnedFd::from_raw_fd(fd) };
    let size = |option| {
        let mut value: libc::c_int = 0;
        let mut len = size_of::<libc::c_int>() as libc::socklen_t;
        // SAFETY: value and len are live locals of the sizes the kernel writes.
        let rc = unsafe {
            libc::getsockopt(
                socket.as_raw_fd(),
                libc::SOL_SOCKET,
                option,
                (&raw mut value).cast(),
                &mut len,
            )
        };
        (rc == 0 && value > 0).then(|| value as u64 / 2)
    };
    Some((size(libc::SO_RCVBUF)?, size(libc::SO_SNDBUF)?))
}

/// The CPU this thread is running on, for the unit observer's trace lines.
#[cfg(feature = "testing")]
#[inline]
pub fn cpu() -> u32 {
    // SAFETY: sched_getcpu takes no pointers and has no program-visible effect.
    unsafe { libc::sched_getcpu() as u32 }
}

/// The count of CPUs this process may run on when it starts (`sched_getaffinity`).
#[inline]
pub fn allowed_cpu_count() -> usize {
    // SAFETY: zeroed is the empty set; the call fills it.
    let mut set: libc::cpu_set_t = unsafe { std::mem::zeroed() };
    let rc = unsafe { libc::sched_getaffinity(0, size_of::<libc::cpu_set_t>(), &mut set) };
    if rc == 0 {
        let count = unsafe { libc::CPU_COUNT(&set) };
        if count > 0 {
            return count as usize;
        }
    }
    std::thread::available_parallelism().map_or(1, usize::from)
}

/// Whether this host confines a process to a CPU subset (affinity masks).
pub const AFFINITY: bool = true;

/// Confine this process to the first `n` CPUs it may run on, for tests of the
/// derived worker count. Panics if fewer than `n` are allowed.
pub fn confine_to_cpus(n: usize) {
    // SAFETY: zeroed is the empty set; sched_getaffinity fills `current`, and
    // sched_setaffinity reads `subset`, both of the size passed.
    unsafe {
        let mut current: libc::cpu_set_t = std::mem::zeroed();
        assert_eq!(
            libc::sched_getaffinity(0, size_of::<libc::cpu_set_t>(), &mut current),
            0
        );
        let mut subset: libc::cpu_set_t = std::mem::zeroed();
        let mut picked = 0;
        for cpu in 0..libc::CPU_SETSIZE as usize {
            if picked < n && libc::CPU_ISSET(cpu, &current) {
                libc::CPU_SET(cpu, &mut subset);
                picked += 1;
            }
        }
        assert_eq!(picked, n);
        assert_eq!(
            libc::sched_setaffinity(0, size_of::<libc::cpu_set_t>(), &subset),
            0
        );
    }
}

/// The CPUs this process may run on (`sched_getaffinity`).
#[inline]
pub fn allowed_cpus() -> Vec<usize> {
    // SAFETY: zeroed is the empty set; the call fills it.
    let mut set: libc::cpu_set_t = unsafe { std::mem::zeroed() };
    let rc = unsafe { libc::sched_getaffinity(0, size_of::<libc::cpu_set_t>(), &mut set) };
    if rc == 0 {
        let cpus: Vec<usize> = (0..libc::CPU_SETSIZE as usize)
            .filter(|&c| unsafe { libc::CPU_ISSET(c, &set) })
            .collect();
        if !cpus.is_empty() {
            return cpus;
        }
    }
    (0..std::thread::available_parallelism().map_or(1, usize::from)).collect()
}

/// Pin the calling OS thread to a single CPU (`sched_setaffinity`).
pub fn pin_current_thread_to_cpu(cpu: usize) -> Result<(), String> {
    pin_current_thread_to_cpus(std::slice::from_ref(&cpu))
}

/// Pin the calling OS thread to `cpus` (`sched_setaffinity`).
pub fn pin_current_thread_to_cpus(cpus: &[usize]) -> Result<(), String> {
    if cpus.is_empty() {
        return Err("sched_setaffinity requires at least one CPU".into());
    }
    // SAFETY: zeroed is the empty set; every CPU is bounds-checked against CPU_SETSIZE.
    let mut set: libc::cpu_set_t = unsafe { std::mem::zeroed() };
    for &cpu in cpus {
        if cpu >= libc::CPU_SETSIZE as usize {
            return Err(format!(
                "CPU {cpu} exceeds libc::CPU_SETSIZE ({})",
                libc::CPU_SETSIZE
            ));
        }
        // SAFETY: `cpu < CPU_SETSIZE`.
        unsafe { libc::CPU_SET(cpu, &mut set) };
    }
    // SAFETY: `set` is a valid initialized cpu_set_t.
    let rc = unsafe { libc::sched_setaffinity(0, size_of::<libc::cpu_set_t>(), &set) };
    if rc != 0 {
        return Err(format!(
            "sched_setaffinity failed: {}",
            io::Error::last_os_error()
        ));
    }
    Ok(())
}

/// Parse a Linux sysfs CPU list such as `"0,8"` or `"0-3,8-11"`.
pub fn parse_cpu_list(text: &str) -> Vec<usize> {
    let mut cpus = Vec::new();
    for part in text.trim().split(',') {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        if let Some((lo, hi)) = part.split_once('-') {
            if let (Ok(lo), Ok(hi)) = (lo.trim().parse::<usize>(), hi.trim().parse::<usize>())
                && lo <= hi
            {
                cpus.extend(lo..=hi);
            }
        } else if let Ok(cpu) = part.parse::<usize>() {
            cpus.push(cpu);
        }
    }
    cpus.sort_unstable();
    cpus.dedup();
    cpus
}

/// Logical SMT siblings sharing `cpu`'s physical core, read from sysfs.
/// Falls back to `[cpu]` if sysfs is unavailable.
pub fn thread_siblings(cpu: usize) -> Vec<usize> {
    let path = format!("/sys/devices/system/cpu/cpu{cpu}/topology/thread_siblings_list");
    let parsed = std::fs::read_to_string(path)
        .ok()
        .map(|s| parse_cpu_list(&s))
        .unwrap_or_default();
    if parsed.is_empty() { vec![cpu] } else { parsed }
}

/// Kernel-isolated CPUs listed in `/sys/devices/system/cpu/isolated`, if any.
pub fn isolated_cpus() -> Vec<usize> {
    std::fs::read_to_string("/sys/devices/system/cpu/isolated")
        .ok()
        .map(|s| parse_cpu_list(&s))
        .unwrap_or_default()
}

/// Pins this process's main thread, and the threads it starts later, to `cpu`.
#[cfg(feature = "unit-check")]
#[inline]
pub fn pin_to_cpu(cpu: usize) {
    // SAFETY: a one-CPU set for this process's main thread.
    unsafe {
        let mut set: libc::cpu_set_t = std::mem::zeroed();
        libc::CPU_SET(cpu, &mut set);
        libc::sched_setaffinity(0, size_of::<libc::cpu_set_t>(), &set);
    }
}

/// Minor page faults taken by the calling thread.
#[cfg(feature = "unit-check")]
#[inline]
pub fn thread_minor_faults() -> i64 {
    let mut usage = std::mem::MaybeUninit::<libc::rusage>::uninit();
    // SAFETY: getrusage writes the whole rusage on success.
    assert_eq!(
        unsafe { libc::getrusage(libc::RUSAGE_THREAD, usage.as_mut_ptr()) },
        0
    );
    unsafe { usage.assume_init() }.ru_minflt
}

/// The names of this process's live threads.
#[cfg(feature = "unit-check")]
#[inline]
#[expect(clippy::unwrap_used, reason = "unit check: failure fails the check")]
pub fn thread_names() -> Vec<String> {
    std::fs::read_dir("/proc/self/task")
        .unwrap()
        .filter_map(|task| std::fs::read_to_string(task.unwrap().path().join("comm")).ok())
        .map(|comm| comm.trim_end().to_owned())
        .collect()
}

/// Whether file operations take the `hirsel-host` helper thread: only epoll
/// has no ring to submit them to.
#[cfg(feature = "unit-check")]
#[inline]
#[expect(clippy::unwrap_used, reason = "unit check: the reactor is chosen")]
pub fn file_helper_expected() -> bool {
    hirsel_rt_reactor::reactor().unwrap() == hirsel_rt_reactor::Reactor::Epoll
}

#[cfg(feature = "unit-check")]
/// The directory listing this process's open descriptors.
pub const FD_DIR: &str = "/proc/self/fd";

/// The PID an inherited listener's `LISTEN_PID` names: this process, which
/// the launcher's clone made before it wrote the environment.
#[inline]
pub fn activation_pid() -> u32 {
    std::process::id()
}

/// A shell's spelling of `activation_pid` for the process it execs: its own PID.
#[cfg(feature = "unit-check")]
pub const ACTIVATION_PID_SHELL: &str = "$$";

/// The kernel's current name for the open file `fd`.
pub fn file_path(fd: RawFd) -> io::Result<std::path::PathBuf> {
    std::fs::read_link(format!("/proc/self/fd/{fd}"))
}

/// Whether the open descriptor `fd` is the running executable's file.
#[inline]
pub fn running_image(fd: RawFd) -> io::Result<bool> {
    use std::os::unix::fs::MetadataExt;
    let image = std::fs::metadata(format!("/proc/self/fd/{fd}"))?;
    let running = std::fs::metadata("/proc/self/exe")?;
    Ok((image.dev(), image.ino()) == (running.dev(), running.ino()))
}

/// The path that opens the store directory a launcher passed on descriptor 5.
pub const INHERITED_STORE: &[u8] = b"/proc/self/fd/5";

/// This process's page map (`/proc/self/pagemap`): one word per virtual page
/// whose bits 63 (present) and 62 (swapped) tell a page with no page table
/// entry, which reads as zero in a private anonymous mapping. `None` when it
/// cannot be opened.
#[inline]
pub fn page_map() -> Option<std::fs::File> {
    std::fs::File::open("/proc/self/pagemap").ok()
}

/// This process's resident set in bytes (`/proc/self/statm`).
#[inline]
pub fn resident_bytes() -> Option<u64> {
    let statm = std::fs::read_to_string("/proc/self/statm").ok()?;
    let pages = statm.split_ascii_whitespace().nth(1)?.parse::<u64>().ok()?;
    Some(pages * crate::extent::page_bytes() as u64)
}

/// This process's mappings as `/proc/self/maps` lists them, for a profile's
/// symbolization.
#[cfg(feature = "prof")]
#[inline]
pub fn mappings() -> Option<Vec<u8>> {
    std::fs::read("/proc/self/maps").ok()
}

/// EMB-3: write to a pipe fd on Linux without altering the process-wide
/// `SIGPIPE` disposition. Blocks `SIGPIPE` on this thread around `writev`,
/// drains a newly generated thread-pending `SIGPIPE` via zero-timeout
/// `sigtimedwait` on `EPIPE`, and restores the previous thread mask.
///
/// # Safety
/// `parts` points to pinned readable buffers for the duration of the syscall.
#[inline]
pub unsafe fn writev_pipe_nosigpipe(fd: i32, parts: &[libc::iovec; 2]) -> Result<isize, i32> {
    // SAFETY: thread-local sigmask save/restore + writev + zero-timeout drain.
    unsafe {
        let mut pipe_set: libc::sigset_t = std::mem::zeroed();
        libc::sigemptyset(&mut pipe_set);
        libc::sigaddset(&mut pipe_set, libc::SIGPIPE);
        let mut prev_set: libc::sigset_t = std::mem::zeroed();
        let masked = libc::pthread_sigmask(libc::SIG_BLOCK, &pipe_set, &mut prev_set) == 0;
        let already_pending = if masked && libc::sigismember(&prev_set, libc::SIGPIPE) == 1 {
            let mut pending: libc::sigset_t = std::mem::zeroed();
            libc::sigpending(&mut pending) == 0 && libc::sigismember(&pending, libc::SIGPIPE) == 1
        } else {
            false
        };
        let result = loop {
            let rc = libc::writev(fd, parts.as_ptr(), parts.len() as i32);
            if rc >= 0 {
                break Ok(rc);
            }
            let e = io::Error::last_os_error()
                .raw_os_error()
                .unwrap_or(libc::EIO);
            if e != libc::EINTR {
                break Err(e);
            }
        };
        if result == Err(libc::EPIPE) && masked && !already_pending {
            let zero = libc::timespec {
                tv_sec: 0,
                tv_nsec: 0,
            };
            loop {
                let rc = libc::sigtimedwait(&pipe_set, std::ptr::null_mut(), &zero);
                if rc >= 0
                    || io::Error::last_os_error()
                        .raw_os_error()
                        .unwrap_or(libc::EIO)
                        != libc::EINTR
                {
                    break;
                }
            }
        }
        if masked {
            libc::pthread_sigmask(libc::SIG_SETMASK, &prev_set, std::ptr::null_mut());
        }
        result
    }
}

/// An unnamed shared memory object of `bytes`, sealed against growing and shrinking: a
/// telemetry sink region (launch.md "The Telemetry Unit").
pub fn shared_memory(bytes: u64) -> io::Result<OwnedFd> {
    // SAFETY: memfd_create reads one NUL-terminated name.
    let raw = unsafe {
        libc::memfd_create(
            c"hirsel-telemetry".as_ptr(),
            libc::MFD_CLOEXEC | libc::MFD_ALLOW_SEALING,
        )
    };
    if raw < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the descriptor is fresh and owned.
    let fd = unsafe { OwnedFd::from_raw_fd(raw) };
    std::fs::File::from(fd.try_clone()?).set_len(bytes)?;
    let seals = libc::F_SEAL_GROW | libc::F_SEAL_SHRINK | libc::F_SEAL_SEAL;
    // SAFETY: fcntl on an owned descriptor.
    if unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_ADD_SEALS, seals) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(fd)
}

/// The size a shared memory object of `bytes` has: exactly `bytes`.
pub fn shared_memory_size(bytes: u64) -> u64 {
    bytes
}

/// Whether the shared memory object `fd` can neither grow nor shrink.
pub fn shared_memory_fixed(fd: RawFd) -> bool {
    // SAFETY: F_GET_SEALS only reads the object's seals.
    let seals = unsafe { libc::fcntl(fd, libc::F_GET_SEALS) };
    let fixed = libc::F_SEAL_GROW | libc::F_SEAL_SHRINK;
    seals >= 0 && seals & fixed == fixed
}
