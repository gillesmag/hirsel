//! Starting a launcher child on Linux: `clone3` with `CLONE_PIDFD` (and
//! `CLONE_INTO_CGROUP` under a delegated subtree), then in the child the
//! parent-death signal, a new session, the working directory, the descriptor
//! slots and `execveat` of the verified image (launch.md, "Children").
use std::ffi::CString;
use std::fs::{File, OpenOptions};
use std::io::{self, Read};
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

use crate::launcher::spawn::{IMAGE_FD, Prepared, pointers};
use crate::launcher::{duplicate_from, wait_pid};

#[cfg(test)]
pub(crate) const PENDING_EXEC: bool = true;

/// A started child, pinned by its pidfd until it is reaped.
pub struct Spawned {
    pid: libc::pid_t,
    pidfd: OwnedFd,
}

impl Spawned {
    pub fn pid(&self) -> libc::pid_t {
        self.pid
    }

    /// Send `signal` to the child. A child that has exited is not an error.
    pub fn signal(&self, signal: i32) -> io::Result<()> {
        send(&self.pidfd, signal)
    }

    /// Whether the child has exited, without waiting or reaping it.
    pub fn exited(&self) -> bool {
        let mut record = libc::pollfd {
            fd: self.pidfd.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: poll borrows one initialized record and does not wait.
        unsafe { libc::poll(&raw mut record, 1, 0) > 0 && record.revents & libc::POLLIN != 0 }
    }

    /// The child's exit source for a readiness set: its pidfd, removed from the set when its watch ends.
    pub(crate) fn exit_source(&self) -> (hirsel_rt_reactor::ready::Child<'_>, Option<RawFd>) {
        let fd = self.pidfd.as_raw_fd();
        (self.pidfd.as_fd(), Some(fd))
    }
}

fn send(pidfd: &OwnedFd, signal: i32) -> io::Result<()> {
    // SAFETY: a pidfd signal reaches only the process it pins.
    let rc = unsafe {
        libc::syscall(
            libc::SYS_pidfd_send_signal,
            pidfd.as_raw_fd(),
            signal,
            std::ptr::null::<libc::siginfo_t>(),
            0,
        )
    };
    if rc != 0 {
        let error = io::Error::last_os_error();
        if error.raw_os_error() != Some(libc::ESRCH) {
            return Err(error);
        }
    }
    Ok(())
}

fn pidfd(pid: u32) -> io::Result<OwnedFd> {
    // SAFETY: pidfd_open pins a kernel process identity, with no signal.
    let raw = unsafe { libc::syscall(libc::SYS_pidfd_open, pid, 0) } as RawFd;
    if raw < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: successful pidfd_open returns a fresh owned descriptor.
    Ok(unsafe { OwnedFd::from_raw_fd(raw) })
}

/// Result of polling a pending child's close-on-exec error pipe.
pub(crate) enum ExecPoll {
    Pending,
    Ready(Spawned),
    Failed(io::Error),
}

/// Outcome of beginning a child spawn.
pub(crate) enum StartOutcome {
    #[allow(dead_code)]
    Started(Spawned),
    Pending(PendingSpawn),
}

/// A cloned child whose exec acknowledgement has not yet arrived.
pub(crate) struct PendingSpawn {
    pid: libc::pid_t,
    pidfd: Option<OwnedFd>,
    errors: File,
    buf: [u8; size_of::<i32>()],
    len: usize,
}

impl PendingSpawn {
    pub(crate) fn error_fd(&self) -> RawFd {
        self.errors.as_raw_fd()
    }

    pub(crate) fn exit_source(&self) -> (hirsel_rt_reactor::ready::Child<'_>, Option<RawFd>) {
        let pidfd = self.pidfd.as_ref().expect("pending pidfd");
        let fd = pidfd.as_raw_fd();
        (pidfd.as_fd(), Some(fd))
    }

    pub fn signal(&self, signal: i32) -> io::Result<()> {
        match &self.pidfd {
            Some(pidfd) => send(pidfd, signal),
            None => Ok(()),
        }
    }

    /// EOF with no error bytes transfers the child to `Spawned`. On failure the
    /// caller still owns this pending child and must finish reaping it.
    pub(crate) fn poll_exec(&mut self) -> ExecPoll {
        loop {
            match self.errors.read(&mut self.buf[self.len..]) {
                Ok(0) => {
                    if self.len == 0 {
                        let pidfd = self.pidfd.take().expect("pending pidfd");
                        return ExecPoll::Ready(Spawned {
                            pid: self.pid,
                            pidfd,
                        });
                    }
                    return ExecPoll::Failed(io::Error::from(io::ErrorKind::UnexpectedEof));
                }
                Ok(n) => {
                    self.len += n;
                    if self.len == self.buf.len() {
                        return ExecPoll::Failed(io::Error::from_raw_os_error(i32::from_ne_bytes(
                            self.buf,
                        )));
                    }
                }
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                    return ExecPoll::Pending;
                }
                Err(error) => {
                    let _ = self.signal(libc::SIGKILL);
                    return ExecPoll::Failed(error);
                }
            }
        }
    }

    /// Kill and reap an unfinished pending child (e.g. on launcher teardown).
    pub(crate) fn kill_and_reap(mut self) {
        if let Some(pidfd) = self.pidfd.take() {
            let _ = send(&pidfd, libc::SIGKILL);
            let _ = wait_pid(self.pid);
        }
    }

    /// Reap after the cgroup has drained, within the same cleanup budget.
    pub(crate) fn reap_until(&mut self, deadline: std::time::Instant) -> io::Result<()> {
        crate::launcher::wait_pid_until(self.pid, deadline)?;
        self.pidfd.take();
        Ok(())
    }

    /// The launcher is shutting down and recovery still owns this cgroup name.
    pub(crate) fn leave_for_recovery(mut self) {
        let _ = self.signal(libc::SIGKILL);
        self.pidfd.take();
    }

    /// Block until the exec pipe completes (used by synchronous `start`).
    pub fn wait(mut self) -> io::Result<Spawned> {
        loop {
            match self.poll_exec() {
                ExecPoll::Ready(spawned) => return Ok(spawned),
                ExecPoll::Failed(error) => return Err(error),
                ExecPoll::Pending => {
                    let mut record = libc::pollfd {
                        fd: self.errors.as_raw_fd(),
                        events: libc::POLLIN,
                        revents: 0,
                    };
                    // SAFETY: poll borrows one initialized record.
                    if unsafe { libc::poll(&raw mut record, 1, -1) } < 0 {
                        let error = io::Error::last_os_error();
                        if error.kind() == io::ErrorKind::Interrupted {
                            continue;
                        }
                        self.kill_and_reap();
                        return Err(error);
                    }
                }
            }
        }
    }
}

impl Drop for PendingSpawn {
    fn drop(&mut self) {
        if let Some(pidfd) = self.pidfd.take() {
            let _ = send(&pidfd, libc::SIGKILL);
            let _ = wait_pid(self.pid);
        }
    }
}

#[cfg(test)]
fn test_exec_delay_ms(program: &CString) -> u64 {
    let Ok(text) = program.to_str() else {
        return 0;
    };
    let name = Path::new(text)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("");
    name.rsplit_once("-delay-")
        .and_then(|(_, rest)| rest.strip_suffix("ms"))
        .and_then(|digits| digits.parse::<u64>().ok())
        .unwrap_or(0)
}

/// Open `path` as a working directory for [`begin`].
pub(crate) fn open_cwd(path: &Path) -> io::Result<OwnedFd> {
    Ok(OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_PATH | libc::O_DIRECTORY)
        .open(path)?
        .into())
}

/// The data limit a child's `HIRSEL_MEMORY_LIMIT` in `env` names, which it starts under
/// as its soft `RLIMIT_DATA`: its guard only ever lowers the limit it inherits, so a limit
/// above the launcher's own holds only once the child starts under it.
fn data_limit(env: &[CString]) -> io::Result<Option<u64>> {
    env.iter()
        .find_map(|entry| entry.to_bytes().strip_prefix(b"HIRSEL_MEMORY_LIMIT="))
        .map(|text| {
            hirsel_guard::parse_limit(text).ok_or_else(|| io::ErrorKind::InvalidInput.into())
        })
        .transpose()
}

pub fn begin(
    prepared: &Prepared,
    cwd: BorrowedFd<'_>,
    cgroup: Option<&File>,
    serving: bool,
) -> io::Result<StartOutcome> {
    let program = &prepared.program;
    #[cfg(test)]
    let delay_ms = test_exec_delay_ms(program);
    let arguments = pointers(&prepared.argv);
    let mut envp = pointers(&prepared.env);
    let data_limit = data_limit(&prepared.env)?;
    // Two slots: LISTEN_PID, written in the child once it has its PID, and the end.
    if serving {
        envp.pop();
        envp.extend([std::ptr::null(), std::ptr::null()]);
    }
    let fds: Vec<_> = prepared.layout.mappings().collect();
    let parent = std::process::id() as libc::pid_t;
    let report_slot = fds
        .iter()
        .map(|&(_, target)| target)
        .max()
        .unwrap_or(2)
        .max(2)
        + 1;
    let (errors, report) = error_pipe(report_slot)?;
    let mut child_fd = -1;
    const CLONE_INTO_CGROUP: u64 = 0x2_0000_0000;
    // Linux clone_args version 2 ends with the cgroup directory descriptor.
    let mut args = [0u64; 11];
    args[0] = libc::CLONE_PIDFD as u64;
    args[1] = (&raw mut child_fd) as u64;
    args[4] = libc::SIGCHLD as u64;
    if let Some(cgroup) = cgroup {
        args[0] |= CLONE_INTO_CGROUP;
        args[10] = cgroup.as_raw_fd() as u64;
    }
    // SAFETY: these flags give the child private memory and descriptors.
    // The child calls only syscalls on already prepared data before exec.
    let mut child = unsafe {
        libc::syscall(
            libc::SYS_clone3,
            args.as_ptr(),
            std::mem::size_of_val(&args),
        ) as libc::pid_t
    };
    if child < 0 {
        let error = io::Error::last_os_error();
        if cgroup.is_some() || !matches!(error.raw_os_error(), Some(libc::ENOSYS | libc::EPERM)) {
            return Err(error);
        }
        // SAFETY: fork has the same child-side constraints as clone3 above.
        child = unsafe { libc::fork() };
        if child < 0 {
            return Err(io::Error::last_os_error());
        }
    }
    if child == 0 {
        // SAFETY: only this fork's descriptors, memory and signal state change.
        unsafe {
            exec(
                program,
                &arguments,
                &mut envp,
                &fds,
                cwd.as_raw_fd(),
                report.as_raw_fd(),
                report_slot,
                parent,
                serving,
                prepared.layout.image().is_some(),
                data_limit,
                #[cfg(test)]
                delay_ms,
            )
        }
    }
    drop(report);
    let fd = if child_fd < 0 {
        pidfd(child as u32).inspect_err(|_| {
            // SAFETY: this unreaped PID belongs to our fork.
            unsafe { libc::kill(child, libc::SIGKILL) };
            let _ = wait_pid(child);
        })?
    } else {
        // SAFETY: CLONE_PIDFD installed a new descriptor in the parent.
        unsafe { OwnedFd::from_raw_fd(child_fd) }
    };
    Ok(StartOutcome::Pending(PendingSpawn {
        pid: child,
        pidfd: Some(fd),
        errors,
        buf: [0; size_of::<i32>()],
        len: 0,
    }))
}

pub fn start(
    prepared: &Prepared,
    cwd: BorrowedFd<'_>,
    cgroup: Option<&File>,
    serving: bool,
) -> io::Result<Spawned> {
    match begin(prepared, cwd, cgroup, serving)? {
        StartOutcome::Started(spawned) => Ok(spawned),
        StartOutcome::Pending(pending) => pending.wait(),
    }
}

fn error_pipe(source_floor: RawFd) -> io::Result<(File, OwnedFd)> {
    let mut fds = [0; 2];
    // SAFETY: pipe2 initializes two descriptors and neither survives exec.
    if unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) } == -1 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the pipe ends are fresh descriptors.
    let (read, write) = unsafe { (File::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1])) };
    // The parent polls the read end nonblocking; the child's write end stays blocking.
    // SAFETY: fcntl on an owned descriptor.
    if unsafe { libc::fcntl(read.as_raw_fd(), libc::F_SETFL, libc::O_NONBLOCK) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok((read, duplicate_from(write.as_raw_fd(), source_floor)?))
}

#[allow(clippy::too_many_arguments)]
unsafe fn exec(
    program: &CString,
    argv: &[*const libc::c_char],
    env: &mut [*const libc::c_char],
    fds: &[(RawFd, RawFd)],
    cwd: RawFd,
    report: RawFd,
    report_slot: RawFd,
    parent: libc::pid_t,
    serving: bool,
    image: bool,
    data_limit: Option<u64>,
    #[cfg(test)] delay_ms: u64,
) -> ! {
    // SAFETY: this runs after clone in the child. The pointers and fd sources
    // were prepared by the parent. Every operation here is async-signal-safe.
    unsafe {
        if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL, 0, 0, 0) != 0
            || libc::setsid() < 0
            || libc::fchdir(cwd) != 0
            // sigpipe-child-pre-exec: the child restores the default disposition before execve.
            || libc::signal(libc::SIGPIPE, libc::SIG_DFL) == libc::SIG_ERR
        {
            failed(report, *libc::__errno_location());
        }
        if libc::getppid() != parent {
            failed(report, libc::ESRCH);
        }
        for &(source, target) in fds {
            if libc::dup2(source, target) < 0 {
                failed(report, *libc::__errno_location());
            }
        }
        // Keep the exec-error pipe above all inherited targets.
        if report != report_slot && libc::dup3(report, report_slot, libc::O_CLOEXEC) < 0 {
            failed(report, *libc::__errno_location());
        }
        // No undesignated descriptor below the report pipe survives exec.
        for fd in 3..report_slot {
            if !fds.iter().any(|&(_, target)| target == fd) {
                libc::close(fd);
            }
        }
        if libc::syscall(
            libc::SYS_close_range,
            report_slot as u32 + 1,
            u32::MAX,
            0u32,
        ) < 0
        {
            failed(report_slot, *libc::__errno_location());
        }
        // `data_limit`, never above the hard limit.
        if let Some(limit) = data_limit {
            let mut data = libc::rlimit {
                rlim_cur: 0,
                rlim_max: 0,
            };
            libc::getrlimit(libc::RLIMIT_DATA, &mut data);
            data.rlim_cur = limit.min(data.rlim_max);
            if libc::setrlimit(libc::RLIMIT_DATA, &data) != 0 {
                failed(report_slot, *libc::__errno_location());
            }
        }
        let mut activation = *b"LISTEN_PID=0000000000\0";
        if serving {
            let mut pid = libc::getpid() as u32;
            for digit in activation[11..21].iter_mut().rev() {
                *digit = b'0' + (pid % 10) as u8;
                pid /= 10;
            }
            let slot = env.len() - 2;
            env[slot] = activation.as_ptr().cast();
        }
        #[cfg(test)]
        if delay_ms > 0 {
            let ts = libc::timespec {
                tv_sec: (delay_ms / 1000) as libc::time_t,
                tv_nsec: ((delay_ms % 1000) * 1_000_000) as libc::c_long,
            };
            libc::nanosleep(&ts, std::ptr::null_mut());
        }
        if image {
            libc::syscall(
                libc::SYS_execveat,
                IMAGE_FD,
                c"".as_ptr(),
                argv.as_ptr(),
                env.as_ptr(),
                libc::AT_EMPTY_PATH,
            );
        } else {
            libc::execve(program.as_ptr(), argv.as_ptr(), env.as_ptr());
        }
        failed(report_slot, *libc::__errno_location());
    }
}

unsafe fn failed(report: RawFd, errno: i32) -> ! {
    let bytes = errno.to_ne_bytes();
    // SAFETY: the report pipe is live and the four-byte write is atomic.
    unsafe {
        while libc::write(report, bytes.as_ptr().cast(), bytes.len()) < 0
            && *libc::__errno_location() == libc::EINTR
        {}
        libc::_exit(127);
    }
}

fn lower_rlimit(resource: libc::__rlimit_resource_t, soft: u64, hard: u64) -> io::Result<()> {
    let mut current = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    // SAFETY: getrlimit writes one initialized record.
    if unsafe { libc::getrlimit(resource, &mut current) } != 0 {
        return Err(io::Error::last_os_error());
    }
    let next = libc::rlimit {
        rlim_cur: soft.min(current.rlim_cur),
        rlim_max: hard.min(current.rlim_max),
    };
    // SAFETY: setrlimit reads one initialized record.
    if unsafe { libc::setrlimit(resource, &next) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// Apply kernel bounds to a Source publish child between `fork` and `exec`:
/// `RLIMIT_CPU` (soft = `cpu_seconds`, hard = `cpu_seconds + 1`), zero core dumps,
/// and parent-death `SIGKILL`.
pub(crate) fn confine_publish_child(cpu_seconds: u64) -> io::Result<()> {
    lower_rlimit(libc::RLIMIT_CPU, cpu_seconds, cpu_seconds.saturating_add(1))?;
    lower_rlimit(libc::RLIMIT_CORE, 0, 0)?;
    // SAFETY: prctl with PR_SET_PDEATHSIG reads one integer signal argument.
    if unsafe { libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// Whether child `pid` has exited, without reaping it.
pub(crate) fn child_exited(pid: libc::pid_t) -> io::Result<bool> {
    // SAFETY: an all-zero siginfo is valid output storage for waitid.
    let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
    // SAFETY: waitid inspects our own child without reaping it.
    let rc = unsafe {
        libc::waitid(
            libc::P_PID,
            pid as libc::id_t,
            &mut info,
            libc::WEXITED | libc::WNOHANG | libc::WNOWAIT,
        )
    };
    if rc == 0 {
        Ok(unsafe { info.si_pid() } != 0)
    } else {
        Err(io::Error::last_os_error())
    }
}

/// Open the directory `leaf` beneath `dir`, refusing any link on the way.
pub(crate) fn open_beneath(
    dir: BorrowedFd<'_>,
    leaf: impl AsRef<std::ffi::OsStr>,
) -> io::Result<OwnedFd> {
    use rustix::fs::{Mode, OFlags, ResolveFlags};
    Ok(rustix::fs::openat2(
        dir,
        leaf.as_ref(),
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
        ResolveFlags::BENEATH | ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_MAGICLINKS,
    )?)
}

#[cfg(test)]
mod tests {
    use crate::child_env::{Kind, command};
    use crate::launcher::spawn::start;
    use crate::launcher::wait_pid;
    use std::io;
    use std::os::fd::{OwnedFd, RawFd};
    use std::path::Path;

    /// A child started with `HIRSEL_MEMORY_LIMIT` runs under that data limit even above
    /// the launcher's own, which its guard alone could never raise (G-33's pack host).
    #[test]
    fn a_childs_memory_limit_is_its_data_limit() {
        let mut data = libc::rlimit {
            rlim_cur: 0,
            rlim_max: 0,
        };
        // SAFETY: getrlimit writes one record.
        assert_eq!(unsafe { libc::getrlimit(libc::RLIMIT_DATA, &mut data) }, 0);
        let above = if data.rlim_cur == libc::RLIM_INFINITY {
            64 << 30
        } else {
            data.rlim_cur + (1 << 30)
        };
        for (limit, expected) in [(above, above.min(data.rlim_max)), (1 << 30, 1 << 30)] {
            let mut check = command("/bin/sh", Kind::Helper);
            check
                .env("HIRSEL_MEMORY_LIMIT", limit.to_string())
                .args(["-c", &format!("test \"$(ulimit -d)\" = {}", expected >> 10)]);
            let child = start(
                &check,
                Path::new("/"),
                Vec::<(OwnedFd, RawFd)>::new(),
                None,
                false,
            )
            .unwrap();
            assert!(
                wait_pid(child.pid()).unwrap().success(),
                "a {limit}-byte HIRSEL_MEMORY_LIMIT is not the child's data limit"
            );
        }
        let mut malformed = command("/bin/true", Kind::Helper);
        malformed.env("HIRSEL_MEMORY_LIMIT", "lots");
        let refused = start(
            &malformed,
            Path::new("/"),
            Vec::<(OwnedFd, RawFd)>::new(),
            None,
            false,
        );
        assert_eq!(refused.err().unwrap().kind(), io::ErrorKind::InvalidInput);
    }
}
