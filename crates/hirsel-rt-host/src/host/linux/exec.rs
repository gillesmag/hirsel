//! Linux Exec child creation and custody. Only the supervisor creates children.
//! Wait, drop and orphan adoption use the same registry lock and pinned pidfds.

use crate::host::exec_supervisor::Birth;
pub use crate::host::exec_supervisor::{
    Process, SetupStep, Signal, SpawnError, SpawnInput, Spawned, Supervisor, Termination,
};
use hirsel_rt_reactor::ready::Selector;
use std::{
    ffi::CString,
    fs, io, mem,
    os::fd::{AsFd, AsRawFd, FromRawFd, OwnedFd, RawFd},
};

pub(crate) struct Identity {
    pub(crate) pid: libc::pid_t,
    pub(crate) fd: OwnedFd,
}

impl Identity {
    pub(crate) fn watch(&self, selector: &Selector, id: u64) -> io::Result<bool> {
        selector.add_exit(self.fd.as_fd(), id)?;
        Ok(false)
    }
    pub(crate) fn wait(&self, options: i32) -> io::Result<Option<Termination>> {
        wait(self.fd.as_raw_fd(), options)
    }
    pub(crate) fn kill_direct(&self) -> io::Result<()> {
        send(self.fd.as_raw_fd(), Signal::Kill)
    }
}

pub(crate) struct Platform;
impl Platform {
    pub(crate) fn new() -> io::Result<Self> {
        Ok(Self)
    }
    pub(crate) fn launch(
        &self,
        input: SpawnInput,
        failure: Option<SetupStep>,
    ) -> Result<Birth, SpawnError> {
        if let Some(pin) = input.pin {
            pin.verify(&input.image).map_err(|error| SpawnError {
                error,
                step: Some(SetupStep::Exec),
            })?;
        }
        let (reader, writer) = pipe()?;
        let mut streams = Streams::new(input.io)?;
        let argv = pointers(&input.argv)?;
        let envp = pointers(&input.envp)?;
        let fds = [
            writer.as_raw_fd(),
            input.cwd.as_raw_fd(),
            streams.child[0].as_raw_fd(),
            streams.child[1].as_raw_fd(),
            streams.child[2].as_raw_fd(),
        ];
        let program = input.image.as_ptr();
        let run = std::process::id() as libc::pid_t;
        let mut pidfd = -1i32;
        // Linux clone_args version 0 (Linux 5.3).
        let mut args = [0u64; 8];
        args[0] = libc::CLONE_PIDFD as u64;
        args[1] = (&raw mut pidfd) as u64;
        args[4] = libc::SIGCHLD as u64;
        // SAFETY: clone3 copies the caller's descriptor table and uses the
        // inherited stack. The child never returns to Rust's runtime.
        let pid =
            unsafe { libc::syscall(libc::SYS_clone3, args.as_ptr(), mem::size_of_val(&args)) };
        if pid == 0 {
            // SAFETY: fork-like clone child, with private fds, pinned C strings
            // and pointer tables, and signals blocked until dispositions reset.
            unsafe {
                execute(
                    fds,
                    run,
                    program,
                    argv.as_ptr(),
                    envp.as_ptr(),
                    matches!(input.io, hirsel_core_net::exec::ChildIo::Terminal { .. }),
                    failure,
                )
            }
        }
        check(pid)?;
        // SAFETY: CLONE_PIDFD transfers a fresh descriptor to the parent.
        let fd = unsafe { OwnedFd::from_raw_fd(pidfd) };
        drop(writer);
        Ok(Birth {
            identity: Identity {
                pid: pid as libc::pid_t,
                fd,
            },
            pipes: mem::take(&mut streams.parent),
            report: reader,
        })
    }
}
pub(crate) fn start_thread(probe: fn() -> io::Result<()>) -> io::Result<()> {
    // Block signals on the creating thread so the child cannot execute an
    // inherited handler during setup. SIGCHLD must not auto-reap our children.
    // SAFETY: the integer-only signal structures are initialized before use.
    unsafe {
        let all = u64::MAX;
        check(libc::syscall(
            libc::SYS_rt_sigprocmask,
            libc::SIG_BLOCK,
            &raw const all,
            std::ptr::null::<u8>(),
            8usize,
        ))?;
        let mut action: libc::sigaction = mem::zeroed();
        check(libc::sigaction(
            libc::SIGCHLD,
            std::ptr::null(),
            &mut action,
        ))?;
        if action.sa_sigaction == libc::SIG_IGN || action.sa_flags & libc::SA_NOCLDWAIT != 0 {
            if action.sa_sigaction == libc::SIG_IGN {
                action.sa_sigaction = libc::SIG_DFL;
            }
            action.sa_flags &= !libc::SA_NOCLDWAIT;
            check(libc::sigaction(
                libc::SIGCHLD,
                &action,
                std::ptr::null_mut(),
            ))?;
        }
    }
    probe()?;
    // SAFETY: process-wide settings for a freshly admitted Exec run.
    unsafe {
        check(libc::prctl(libc::PR_SET_CHILD_SUBREAPER, 1, 0, 0, 0))?;
        check(libc::prctl(libc::PR_SET_DUMPABLE, 0, 0, 0, 0))?;
    }
    Ok(())
}

const EXEC_HOST: &str =
    "Exec requires clone3 with CLONE_PIDFD and close_range (Linux 5.9 or later)";

#[repr(C)]
struct CapHeader {
    version: u32,
    pid: i32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Caps {
    effective: u32,
    permitted: u32,
    inheritable: u32,
}

fn check_credentials() -> Result<(), &'static str> {
    let [mut real, mut effective, mut saved] = [0; 3];
    let mut header = CapHeader {
        version: 0x2008_0522,
        pid: 0,
    };
    let mut caps = [Caps::default(); 2];
    // SAFETY: the version-3 capabilities ABI reads and writes the header and two data rows.
    let ok = unsafe {
        libc::getresuid(&mut real, &mut effective, &mut saved) == 0
            && libc::syscall(libc::SYS_capget, &mut header, caps.as_mut_ptr()) == 0
    };
    if !ok
        || !crate::exec::unprivileged(
            [real, effective, saved],
            caps.map(|cap| cap.effective),
            caps.map(|cap| cap.permitted),
        )
    {
        return Err("Exec requires an unprivileged run");
    }
    Ok(())
}

fn probe_clone() -> bool {
    let mut pidfd = -1i32;
    let mut args = [0u64; 11];
    args[0] = libc::CLONE_PIDFD as u64;
    args[1] = (&raw mut pidfd) as u64;
    args[4] = libc::SIGCHLD as u64;
    // SAFETY: clone3 uses the Linux v2 clone_args layout and writes the pidfd to pidfd.
    // The probe child owns its descriptor table and makes only syscalls before exiting.
    unsafe {
        let result = libc::syscall(
            libc::SYS_clone3,
            args.as_ptr(),
            std::mem::size_of_val(&args),
        );
        if result < 0 {
            return false;
        }
        if result == 0 {
            let ok = libc::syscall(libc::SYS_close_range, 3u32, u32::MAX, 0u32) == 0
                && libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) == 0;
            libc::_exit(i32::from(!ok));
        }
        let fd = OwnedFd::from_raw_fd(pidfd);
        let mut info: libc::siginfo_t = std::mem::zeroed();
        loop {
            if libc::waitid(
                libc::P_PIDFD,
                fd.as_raw_fd() as u32,
                &mut info,
                libc::WEXITED,
            ) == 0
            {
                return info.si_code == libc::CLD_EXITED && info.si_status() == 0;
            }
            if io::Error::last_os_error().kind() != io::ErrorKind::Interrupted {
                return false;
            }
        }
    }
}

/// Exec's startup checks: an unprivileged run with openat2, clone3 with
/// pidfds, and close_range.
pub(crate) fn probe() -> io::Result<()> {
    check_credentials().map_err(io::Error::other)?;
    let openat2 = fs::File::open(".").and_then(|root| {
        hirsel_core_net::unix::open_beneath(root.as_fd(), c".", crate::host::path::DIRECTORY_HANDLE)
    });
    if openat2.is_err() || !probe_clone() {
        return Err(io::Error::other(EXEC_HOST));
    }
    Ok(())
}

fn wait(fd: RawFd, options: i32) -> io::Result<Option<Termination>> {
    loop {
        // SAFETY: waitid writes the documented siginfo variant on success.
        let mut info: libc::siginfo_t = unsafe { mem::zeroed() };
        let status = unsafe {
            libc::waitid(
                libc::P_PIDFD,
                fd as libc::id_t,
                &mut info,
                libc::WEXITED | libc::__WALL | options,
            )
        };
        if status == 0 {
            if unsafe { info.si_pid() } == 0 {
                return Ok(None);
            }
            return Ok(match info.si_code {
                libc::CLD_EXITED => Some(Termination::Exited(unsafe { info.si_status() } as u8)),
                libc::CLD_KILLED | libc::CLD_DUMPED => {
                    Some(Termination::Signalled(unsafe { info.si_status() } as u8))
                }
                _ => None,
            });
        }
        let error = io::Error::last_os_error();
        if error.kind() != io::ErrorKind::Interrupted {
            return Err(error);
        }
    }
}

fn send(fd: RawFd, signal: Signal) -> io::Result<()> {
    // SAFETY: the fd pins the process identity. Null siginfo requests standard user signalling.
    check(unsafe {
        libc::syscall(
            libc::SYS_pidfd_send_signal,
            fd,
            signal.number(),
            std::ptr::null::<libc::siginfo_t>(),
            0u32,
        )
    })
}

fn errno() -> libc::c_int {
    // SAFETY: this thread owns its errno.
    unsafe { *libc::__errno_location() }
}

fn check<N: Into<i64>>(status: N) -> io::Result<()> {
    if status.into() < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

fn owned(fd: RawFd) -> io::Result<OwnedFd> {
    check(fd)?;
    // SAFETY: this receives a freshly allocated file descriptor.
    Ok(unsafe { OwnedFd::from_raw_fd(fd) })
}

fn pipe() -> io::Result<(OwnedFd, OwnedFd)> {
    let mut ends = [-1; 2];
    // SAFETY: pipe2 writes exactly two new descriptors.
    check(unsafe { libc::pipe2(ends.as_mut_ptr(), libc::O_CLOEXEC) })?;
    Ok((owned(ends[0])?, owned(ends[1])?))
}

struct Streams {
    child: [OwnedFd; 3],
    parent: [Option<OwnedFd>; 3],
}

impl Streams {
    fn new(io: hirsel_core_net::exec::ChildIo) -> io::Result<Self> {
        let [stdin, stdout, stderr] = match io {
            hirsel_core_net::exec::ChildIo::Streams(pipes) => pipes,
            hirsel_core_net::exec::ChildIo::Terminal { cols, rows } => {
                let (master, slave) = crate::host::pty::open(cols, rows)?;
                return Ok(Self {
                    child: [slave.try_clone()?, slave.try_clone()?, slave],
                    parent: [Some(master), None, None],
                });
            }
        };
        let (input, input_parent) = Self::one(stdin, false)?;
        let (output, output_parent) = Self::one(stdout, true)?;
        let (error, error_parent) = Self::one(stderr, true)?;
        Ok(Self {
            child: [input, output, error],
            parent: [input_parent, output_parent, error_parent],
        })
    }

    fn one(piped: bool, write: bool) -> io::Result<(OwnedFd, Option<OwnedFd>)> {
        if !piped {
            let mode = if write {
                libc::O_WRONLY
            } else {
                libc::O_RDONLY
            };
            // SAFETY: constant path and no creation flags.
            let null = owned(unsafe { libc::open(c"/dev/null".as_ptr(), mode | libc::O_CLOEXEC) })?;
            return Ok((null, None));
        }
        let (read, send) = pipe()?;
        let (child, parent) = if write { (send, read) } else { (read, send) };
        // SAFETY: each pipe end has a distinct open file description. Change
        // the reactor's end only, leaving blocking stdio for the child.
        check(unsafe { libc::fcntl(parent.as_raw_fd(), libc::F_SETFL, libc::O_NONBLOCK) })?;
        Ok((child, Some(parent)))
    }
}

fn pointers(strings: &[CString]) -> io::Result<Vec<*const libc::c_char>> {
    let mut pointers = Vec::new();
    pointers
        .try_reserve_exact(strings.len().saturating_add(1))
        .map_err(|_| io::Error::from_raw_os_error(libc::ENOMEM))?;
    pointers.extend(strings.iter().map(|s| s.as_ptr()));
    pointers.push(std::ptr::null());
    Ok(pointers)
}

#[repr(C)]
struct SetupReport {
    step: i32,
    errno: i32,
}

pub(crate) fn read_report(reader: OwnedFd) -> io::Result<Option<SpawnError>> {
    use io::Read;
    let mut reader = fs::File::from(reader);
    let mut report = [0; mem::size_of::<SetupReport>()];
    let mut count = 0;
    while count != report.len() {
        match reader.read(&mut report[count..]) {
            Ok(0) if count == 0 => return Ok(None),
            Ok(0) => return Err(io::Error::from_raw_os_error(libc::EIO)),
            Ok(n) => count += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
    let [s0, s1, s2, s3, e0, e1, e2, e3] = report;
    let step = match i32::from_ne_bytes([s0, s1, s2, s3]) {
        1 => SetupStep::Stdio,
        2 => SetupStep::Cwd,
        3 => SetupStep::Close,
        4 => SetupStep::Signals,
        5 => SetupStep::Exec,
        6 => SetupStep::Terminal,
        _ => return Err(io::Error::from_raw_os_error(libc::EIO)),
    };
    Ok(Some(SpawnError {
        error: io::Error::from_raw_os_error(i32::from_ne_bytes([e0, e1, e2, e3])),
        step: Some(step),
    }))
}

#[path = "exec_child.rs"]
mod child_setup;
use child_setup::execute;

struct Orphan {
    identity: Identity,
    watched: bool,
    killed: bool,
}

#[derive(Default)]
pub(crate) struct Adopted {
    children: Vec<Orphan>,
    #[cfg(feature = "unit-check")]
    pub(crate) checks: Vec<(libc::pid_t, bool)>,
}

impl Adopted {
    pub(crate) fn is_empty(&self) -> bool {
        self.children.is_empty()
    }

    pub(crate) fn scan(
        &mut self,
        selector: &Selector,
        next: &mut u64,
        direct: impl Fn(libc::pid_t) -> Option<bool>,
    ) -> bool {
        let mut retry = false;
        // Hold the helper registration lock from enumeration through admission.
        // A newly spawned runtime helper cannot appear as an unregistered orphan.
        let helpers = crate::host::exec_helper::helpers();
        if let Ok(tasks) = fs::read_dir("/proc/self/task") {
            for task in tasks.flatten() {
                let Ok(list) = fs::read_to_string(task.path().join("children")) else {
                    continue;
                };
                for pid in list.split_ascii_whitespace().filter_map(|s| s.parse().ok()) {
                    if direct(pid).is_some()
                        || helpers.iter().any(|&(helper, _)| helper == pid)
                        || self.children.iter().any(|c| c.identity.pid == pid)
                    {
                        continue;
                    }
                    // SAFETY: the untrusted listing supplies only a candidate pidfd.
                    let Ok(fd) =
                        owned(unsafe { libc::syscall(libc::SYS_pidfd_open, pid, 0u32) } as i32)
                    else {
                        continue;
                    };
                    let identity = Identity { pid, fd };
                    if identity.wait(libc::WNOHANG | libc::WNOWAIT).is_err() {
                        continue;
                    }
                    #[cfg(feature = "unit-check")]
                    self.checks.push((pid, true));
                    #[expect(
                        clippy::expect_used,
                        reason = "a u64 ordinal does not wrap in one process"
                    )]
                    let ordinal = next.checked_add(1).expect("Exec ordinal exhausted");
                    *next = ordinal;
                    let watched = identity.watch(selector, *next).is_ok();
                    self.children.push(Orphan {
                        identity,
                        watched,
                        killed: false,
                    });
                }
            }
        }
        drop(helpers);
        self.children.retain_mut(|child| {
            let process = &child.identity;
            match process.wait(libc::WNOHANG | libc::WNOWAIT) {
                Ok(Some(_)) => {
                    // Its own children may have been adopted since enumeration.
                    retry = true;
                    return process
                        .wait(libc::WNOHANG)
                        .is_err_and(|e| e.raw_os_error() != Some(libc::ECHILD));
                }
                Err(error) if error.raw_os_error() == Some(libc::ECHILD) => return false,
                Err(_) => {
                    retry = true;
                    return true;
                }
                Ok(None) => {}
            }
            retry |= !child.watched;
            if !child.killed {
                // SAFETY: the verified unreaped child reserves pid until our wait.
                let pgid = unsafe { libc::getpgid(process.pid) };
                if pgid < 0 {
                    retry = true;
                } else if direct(pgid) != Some(true) {
                    child.killed = process.kill_direct().is_ok();
                    retry |= !child.killed;
                }
            }
            true
        });
        retry
    }
}
