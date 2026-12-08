//! The driver's Linux host mechanisms.
use std::{
    ffi::{CStr, OsString},
    fs::File,
    io,
    num::NonZeroUsize,
    os::{
        fd::{AsRawFd, FromRawFd, OwnedFd, RawFd},
        unix::{ffi::OsStringExt, net::UnixStream, process::CommandExt},
    },
    path::{Path, PathBuf},
    process::Command,
};

mod install;

pub use install::{installed_executable, loaded_libraries};

pub(super) fn runtime_root(uid: libc::uid_t) -> Option<PathBuf> {
    Some(Path::new("/run/user").join(uid.to_string()))
}

/// The kit's Linux linker has both the ELF and Mach-O ports.
pub fn installation_linker(kit: &Path, _library: &Path) -> io::Result<PathBuf> {
    Ok(kit.join("ld.lld"))
}

pub const INSTALLED_LINKER_LIBRARY: Option<&str> = None;

/// A delegated cgroup v2 subtree can hold the launcher's children (launch.md).
pub const CGROUPS: bool = true;

/// Keep the checked image across an atomic replacement of its path.
pub fn release_command(file: &File, executable: &Path) -> Command {
    let mut command = Command::new(format!("/proc/self/fd/{}", file.as_raw_fd()));
    command.arg0(executable);
    command
}

/// Create `to` as a copy of `from`: a reflink (`FICLONE`) where the file
/// system shares extents, else a byte copy into the same new inode.
pub fn clone_file(from: &mut File, to: &Path) -> io::Result<()> {
    let mut to = File::create_new(to)?;
    // SAFETY: FICLONE borrows both descriptors for the call.
    if unsafe { libc::ioctl(to.as_raw_fd(), libc::FICLONE, from.as_raw_fd()) } != 0 {
        io::copy(from, &mut to)?;
    }
    Ok(())
}

/// Reflink `from` into the empty `to` (`FICLONE`). False where the file system
/// shares no extents between them; `to` is then unchanged.
pub fn reflink(to: &File, from: &File) -> bool {
    // SAFETY: FICLONE reads two descriptors, both open for the call. A failed
    // clone leaves the destination unchanged.
    unsafe { libc::ioctl(to.as_raw_fd(), libc::FICLONE, from.as_raw_fd()) == 0 }
}

/// Give the calling thread a descriptor table of its own, released at thread
/// exit, so no other thread's fork copies a descriptor it opens.
pub fn private_descriptors() -> io::Result<()> {
    // Docker's default seccomp profile blocks unshare. Use the close_range
    // syscall directly for the glibc 2.28 ABI floor.
    // SAFETY: close_range takes no pointers. The empty range keeps open
    // descriptors while the kernel gives this thread a private table.
    if unsafe {
        libc::syscall(
            libc::SYS_close_range,
            u32::MAX,
            u32::MAX,
            libc::CLOSE_RANGE_UNSHARE,
        )
    } != 0
    {
        let error = io::Error::last_os_error();
        if error.raw_os_error() != Some(libc::ENOSYS) {
            return Err(error);
        }
        // Kernels without close_range still support unshare.
        // SAFETY: CLONE_FILES takes no pointers and gives this thread a
        // private copy of the descriptor table.
        if unsafe { libc::unshare(libc::CLONE_FILES) } != 0 {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}

/// Have `command`'s child receive `signal` when this process dies, and refuse
/// to start it if this process is already gone.
pub fn die_with_parent(command: &mut Command, signal: i32) {
    let parent = std::process::id();
    // SAFETY: these syscalls only set this child's parent-death signal and
    // inspect its parent, and run between fork and exec.
    unsafe {
        command.pre_exec(move || {
            if libc::prctl(libc::PR_SET_PDEATHSIG, signal) != 0 {
                return Err(io::Error::last_os_error());
            }
            if libc::getppid() as u32 != parent {
                return Err(io::Error::from_raw_os_error(libc::ESRCH));
            }
            Ok(())
        });
    }
}

/// Tie a `run` entry to this process: it is killed when this process dies.
pub fn guard_run_entry(command: &mut Command) {
    command.env_remove("HIRSEL_HOST_PID");
    die_with_parent(command, libc::SIGKILL);
}

/// This thread's errno cell.
pub fn errno_ptr() -> *mut libc::c_int {
    // SAFETY: libc returns this thread's errno cell.
    unsafe { libc::__errno_location() }
}

fn peer_credentials(stream: &UnixStream) -> io::Result<libc::ucred> {
    let mut cred = libc::ucred {
        pid: 0,
        uid: 0,
        gid: 0,
    };
    let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
    // SAFETY: cred and len are live, sized for SO_PEERCRED.
    let rc = unsafe {
        libc::getsockopt(
            stream.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            (&raw mut cred).cast(),
            &mut len,
        )
    };
    if rc == 0 {
        Ok(cred)
    } else {
        Err(io::Error::last_os_error())
    }
}

/// The result of setting a socket option. Linux sets one on a socket whose peer has
/// closed.
pub fn socket_option(set: io::Result<()>) -> io::Result<()> {
    set
}

/// The PID of the process at the other end of `stream`.
pub fn peer_pid(stream: &UnixStream) -> Option<libc::pid_t> {
    peer_credentials(stream).ok().map(|cred| cred.pid)
}

/// The effective UID of the process at the other end of `stream`.
pub fn peer_uid(stream: &UnixStream) -> io::Result<u32> {
    peer_credentials(stream).map(|cred| cred.uid)
}

/// A pipe whose ends are both close-on-exec from creation.
pub fn pipe() -> io::Result<(OwnedFd, OwnedFd)> {
    let mut fds = [0; 2];
    // SAFETY: pipe2 fills two fresh descriptors.
    if unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) } < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: both descriptors are fresh and owned here.
    Ok(unsafe { (OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1])) })
}

/// `recvmsg` on `fd`, every descriptor it receives close-on-exec from receipt.
/// # Safety
/// `header` describes live buffers, as `recvmsg` requires.
pub unsafe fn receive(fd: RawFd, header: &mut libc::msghdr) -> isize {
    // SAFETY: the caller's contract.
    unsafe { libc::recvmsg(fd, header, libc::MSG_CMSG_CLOEXEC) }
}

/// The CPUs this process may run on.
pub fn available_cpus() -> io::Result<NonZeroUsize> {
    let mut mask = vec![0usize; 16];
    loop {
        // SAFETY: The kernel can write up to the allocated byte length to mask.
        let status = unsafe {
            libc::sched_getaffinity(
                0,
                std::mem::size_of_val(mask.as_slice()),
                mask.as_mut_ptr().cast(),
            )
        };
        if status == 0 {
            let count = mask.iter().map(|word| word.count_ones() as usize).sum();
            return NonZeroUsize::new(count)
                .ok_or_else(|| io::Error::other("empty CPU affinity mask"));
        }
        let error = io::Error::last_os_error();
        if error.raw_os_error() != Some(libc::EINVAL) {
            return Err(error);
        }
        // A fixed cpu_set_t can be too small for the kernel's CPU mask.
        mask.resize(mask.len() * 2, 0);
    }
}

/// Make this process adopt its orphaned descendants, so the launcher can reap
/// what a cgroup kill leaves.
pub fn own_orphans() -> io::Result<()> {
    // SAFETY: this prctl only changes who adopts this process's descendants.
    if unsafe { libc::prctl(libc::PR_SET_CHILD_SUBREAPER, 1, 0, 0, 0) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// The path through which this process reaches the open file `fd`.
pub fn fd_path(fd: &impl AsRawFd) -> io::Result<PathBuf> {
    Ok(PathBuf::from(format!("/proc/self/fd/{}", fd.as_raw_fd())))
}

/// Mark every descriptor above stderr close-on-exec. A kernel without
/// close_range (before 5.11) leaves them as they are.
pub fn close_inherited_descriptors() {
    // SAFETY: close_range only changes descriptor flags; it touches no memory.
    unsafe {
        libc::syscall(
            libc::SYS_close_range,
            3u32,
            u32::MAX,
            libc::CLOSE_RANGE_CLOEXEC,
        )
    };
}

/// The path through which another process (a linker this process runs) reads
/// the open file `fd`.
fn shared_path(fd: &impl AsRawFd) -> io::Result<PathBuf> {
    Ok(PathBuf::from(format!(
        "/proc/{}/fd/{}",
        std::process::id(),
        fd.as_raw_fd()
    )))
}

/// The running executable. /proc/self/exe stays bound to the loaded inode
/// across replacement of its path.
pub fn current_image() -> io::Result<PathBuf> {
    Ok(PathBuf::from("/proc/self/exe"))
}

/// An anonymous file that, once sealed, no one can change: a sealed memfd,
/// read by other processes through `shared_path`.
pub struct SealedFile(File);

impl SealedFile {
    pub fn new(name: &CStr) -> io::Result<Self> {
        // SAFETY: the name is NUL-terminated and these flags take no other arguments.
        let fd = unsafe {
            libc::memfd_create(name.as_ptr(), libc::MFD_CLOEXEC | libc::MFD_ALLOW_SEALING)
        };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: memfd_create returned a fresh owned descriptor.
        Ok(Self(unsafe { File::from_raw_fd(fd) }))
    }

    pub fn file(&self) -> &File {
        &self.0
    }

    pub fn file_mut(&mut self) -> &mut File {
        &mut self.0
    }

    /// Forbid every further write, resize and seal.
    pub fn seal(&mut self) -> io::Result<()> {
        let seals =
            libc::F_SEAL_WRITE | libc::F_SEAL_SHRINK | libc::F_SEAL_GROW | libc::F_SEAL_SEAL;
        // SAFETY: the file is open and F_ADD_SEALS takes a single integer argument.
        if unsafe { libc::fcntl(self.0.as_raw_fd(), libc::F_ADD_SEALS, seals) } < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    /// The path through which another process reads the file.
    pub fn path(&self) -> io::Result<PathBuf> {
        shared_path(&self.0)
    }
}

fn owned(fd: RawFd) -> io::Result<File> {
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the call returned a new owned descriptor.
    Ok(unsafe { File::from_raw_fd(fd) })
}

/// Open `name` in `parent` without following it: a directory, a file or the
/// link itself, as a path-only descriptor.
pub fn open_child(parent: &File, name: &CStr) -> io::Result<File> {
    // SAFETY: the descriptor and the NUL-terminated component live through openat.
    owned(unsafe {
        libc::openat(
            parent.as_raw_fd(),
            name.as_ptr(),
            libc::O_PATH | libc::O_NOFOLLOW | libc::O_CLOEXEC,
        )
    })
}

/// The parent of the open directory `directory`.
pub fn open_parent(directory: &File) -> io::Result<File> {
    // SAFETY: directory is live and ".." is a static C string.
    owned(unsafe {
        libc::openat(
            directory.as_raw_fd(),
            c"..".as_ptr(),
            libc::O_PATH | libc::O_DIRECTORY | libc::O_CLOEXEC,
        )
    })
}

/// The target of the link `link`, opened as `name` in `parent`.
pub fn link_target(_parent: &File, _name: &CStr, link: &File) -> io::Result<PathBuf> {
    let mut bytes = vec![0u8; 256];
    loop {
        // SAFETY: an empty name reads the opened link itself. The output buffer
        // is writable for the supplied length and the descriptor stays open.
        let n = unsafe {
            libc::readlinkat(
                link.as_raw_fd(),
                c"".as_ptr(),
                bytes.as_mut_ptr().cast(),
                bytes.len(),
            )
        };
        if n < 0 {
            return Err(io::Error::last_os_error());
        }
        let n = n as usize;
        if n < bytes.len() {
            bytes.truncate(n);
            return Ok(OsString::from_vec(bytes).into());
        }
        bytes.resize(bytes.len() * 2, 0);
    }
}

/// Open the regular file `opened` (`name` in `parent`) for reading. The caller
/// checks that the result is the same file.
pub fn reopen(_parent: &File, _name: &CStr, opened: &File) -> io::Result<File> {
    File::open(format!("/proc/self/fd/{}", opened.as_raw_fd())).map_err(|error| {
        match error.kind() {
            // No /proc: the path-only descriptor cannot be reopened here.
            io::ErrorKind::NotFound => io::ErrorKind::Unsupported.into(),
            _ => error,
        }
    })
}

/// This process's resident set in bytes (`/proc/self/statm`), 0 when it cannot be read.
pub fn resident_bytes() -> u64 {
    std::fs::read_to_string("/proc/self/statm")
        .ok()
        .and_then(|statm| statm.split_whitespace().nth(1)?.parse::<u64>().ok())
        // SAFETY: sysconf reads a constant.
        .map_or(0, |pages| {
            pages * unsafe { libc::sysconf(libc::_SC_PAGESIZE) } as u64
        })
}

/// This process's resident bytes split into anonymous and file-backed pages
/// (`RssAnon`, `RssFile` in `/proc/self/status`): a mapped file's pages can
/// be dropped and read again, anonymous pages cannot.
pub fn resident_split() -> Option<(u64, u64)> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    let field = |name: &str| {
        status
            .lines()
            .find_map(|line| line.strip_prefix(name))?
            .trim()
            .strip_suffix("kB")?
            .trim()
            .parse::<u64>()
            .ok()
            .map(|kib| kib << 10)
    };
    Some((field("RssAnon:")?, field("RssFile:")?))
}

/// This process's peak resident set in bytes since it started (`ru_maxrss`,
/// KiB on Linux), 0 when it cannot be read.
pub fn peak_resident_bytes() -> u64 {
    let mut usage = std::mem::MaybeUninit::<libc::rusage>::uninit();
    // SAFETY: getrusage writes one rusage into the buffer.
    if unsafe { libc::getrusage(libc::RUSAGE_SELF, usage.as_mut_ptr()) } != 0 {
        return 0;
    }
    // SAFETY: the call succeeded, so the whole struct is written.
    let usage = unsafe { usage.assume_init() };
    (usage.ru_maxrss as u64) << 10
}

/// This process's umask, as the kernel reports it in `/proc/self/status`; reading
/// it changes nothing, so no other thread ever creates a file under another mask.
pub fn umask() -> io::Result<u32> {
    let status = std::fs::read_to_string("/proc/self/status")?;
    status
        .lines()
        .find_map(|line| line.strip_prefix("Umask:"))
        .and_then(|value| u32::from_str_radix(value.trim(), 8).ok())
        .ok_or_else(|| io::Error::other("/proc/self/status names no umask"))
}

/// Which count [`boot_clock`] reads: this boot (`/proc/sys/kernel/random/boot_id`)
/// and this time namespace (`/proc/self/ns/time`), whose offsets move
/// CLOCK_BOOTTIME. `None` without a well-formed pair.
pub fn boot_clock_identity() -> Option<String> {
    let boot = std::fs::read_to_string("/proc/sys/kernel/random/boot_id").ok();
    let namespace = std::fs::read_link("/proc/self/ns/time")
        .ok()
        .and_then(|link| link.into_os_string().into_string().ok());
    super::clock_identity(boot.as_deref(), namespace.as_deref())
}

/// CLOCK_BOOTTIME in nanoseconds through `/proc/uptime` (10 ms resolution), as
/// the interval the true time lies in: never stepped, counts suspend.
pub fn boot_clock() -> Option<(u64, u64)> {
    let uptime = std::fs::read_to_string("/proc/uptime").ok()?;
    let (seconds, hundredths) = uptime.split_whitespace().next()?.split_once('.')?;
    let at =
        seconds.parse::<u64>().ok()? * 1_000_000_000 + hundredths.parse::<u64>().ok()? * 10_000_000;
    Some((at, at + 10_000_000))
}

/// The text of process `pid`'s cgroup membership (`/proc/<pid>/cgroup`); this
/// process's own when `pid` is `None`.
pub fn cgroup_membership(pid: Option<libc::pid_t>) -> io::Result<String> {
    match pid {
        Some(pid) => std::fs::read_to_string(format!("/proc/{pid}/cgroup")),
        None => std::fs::read_to_string("/proc/self/cgroup"),
    }
}

/// The text of this process's mount table (`/proc/self/mountinfo`), where the cgroup v2
/// hierarchy is found.
pub fn mountinfo() -> io::Result<String> {
    std::fs::read_to_string("/proc/self/mountinfo")
}

/// The live children of process `pid` (its main thread's, which is every child
/// a single-threaded launcher or a test's child has).
pub fn child_pids(pid: libc::pid_t) -> io::Result<Vec<libc::pid_t>> {
    let text = std::fs::read_to_string(format!("/proc/{pid}/task/{pid}/children"))?;
    text.split_whitespace()
        .map(|child| {
            child
                .parse()
                .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "a child pid"))
        })
        .collect()
}

/// Populate private capture pages in one kernel walk before reading files into them.
pub fn prefault_capture(bytes: &mut [std::mem::MaybeUninit<u8>]) {
    if bytes.len() < 64 << 10 {
        return;
    }
    // SAFETY: sysconf reads a process-wide constant and takes no pointers.
    let page = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
    if page <= 0 {
        return;
    }
    let page = page as usize;
    let start = bytes.as_mut_ptr().align_offset(page);
    let length = bytes.len().saturating_sub(start) / page * page;
    if length > 0 {
        // SAFETY: only complete pages inside this writable allocation are advised.
        // Older kernels fault them in during the read as usual.
        unsafe {
            libc::madvise(
                bytes.as_mut_ptr().add(start).cast(),
                length,
                libc::MADV_POPULATE_WRITE,
            )
        };
    }
}

/// Advise the kernel to drop clean page-cache pages for `file` so write-once
/// cache packs do not accumulate in the cgroup's file cache. Never syncs.
pub fn drop_page_cache(file: &File) {
    // SAFETY: `file` is a valid open descriptor; POSIX_FADV_DONTNEED is an
    // advisory hint that only drops clean pages and never blocks on I/O.
    unsafe {
        libc::posix_fadvise(file.as_raw_fd(), 0, 0, libc::POSIX_FADV_DONTNEED);
    }
}

pub use std::env::current_exe as compiler_executable;

pub(super) fn compiler_path_is_named(executable: &Path) -> io::Result<bool> {
    use std::os::unix::fs::MetadataExt;

    // The kernel appends this suffix to an unlinked image. A real file can
    // have the same suffix, so compare it with the running inode if it exists.
    if !executable
        .as_os_str()
        .as_encoded_bytes()
        .ends_with(b" (deleted)")
    {
        return Ok(true);
    }
    let Ok(named) = executable.metadata() else {
        return Ok(false);
    };
    let running = compiler_executable_metadata(executable)?;
    Ok((named.dev(), named.ino()) == (running.dev(), running.ino()))
}

/// Metadata for the executable identified by the host's running image lookup.
pub fn compiler_executable_metadata(_executable: &Path) -> io::Result<std::fs::Metadata> {
    std::fs::metadata("/proc/self/exe")
}

/// Rename `from` to `to` unless `to` exists, answering `AlreadyExists` then.
pub(crate) fn rename_noreplace(from: &Path, to: &Path) -> io::Result<()> {
    let nul = |path: &Path| {
        std::ffi::CString::new(path.as_os_str().as_encoded_bytes())
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "path contains a NUL byte"))
    };
    let (from, to) = (nul(from)?, nul(to)?);
    // SAFETY: both pointers name NUL-terminated strings that outlive the call.
    let rc = unsafe {
        libc::renameat2(
            libc::AT_FDCWD,
            from.as_ptr(),
            libc::AT_FDCWD,
            to.as_ptr(),
            libc::RENAME_NOREPLACE,
        )
    };
    if rc == 0 {
        return Ok(());
    }
    let error = io::Error::last_os_error();
    if error.raw_os_error() == Some(libc::EINVAL) {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            format!(
                "renameat2(RENAME_NOREPLACE) answered EINVAL: this filesystem has no no-replace rename, or the target lies inside the staged tree ({})",
                to.to_string_lossy()
            ),
        ));
    }
    Err(error)
}
