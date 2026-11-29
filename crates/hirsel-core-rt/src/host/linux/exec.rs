//! Linux Exec child creation and custody. Only the supervisor creates children.
//! Wait, drop and orphan adoption use the same registry lock and pinned pidfds.

use hirsel_core_net::ready::{Event, Selector, Wake};
use std::{
    ffi::{CStr, CString},
    fs, io, mem,
    os::fd::{AsFd, AsRawFd, FromRawFd, OwnedFd, RawFd},
    sync::{Arc, Condvar, Mutex},
    thread::{self, JoinHandle},
};

/// The launcher's resolved inputs, constructed after issue. The image is the
/// verified real path of the executable on disk.
pub struct SpawnInput {
    pub image: Arc<CStr>,
    pub pin: Option<hirsel_core_net::exec::ImagePin>,
    pub cwd: OwnedFd,
    pub argv: Vec<CString>,
    pub envp: Vec<CString>,
    pub piped: [bool; 3],
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Termination {
    Exited(u8),
    Signalled(u8),
}

#[derive(Clone, Copy)]
pub enum Signal {
    Int,
    Term,
    Kill,
}

impl Signal {
    fn number(self) -> i32 {
        match self {
            Self::Int => libc::SIGINT,
            Self::Term => libc::SIGTERM,
            Self::Kill => libc::SIGKILL,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(i32)]
pub(crate) enum SetupStep {
    Stdio = 1,
    Cwd,
    Close,
    Signals,
    Exec,
}

#[derive(Debug)]
pub struct SpawnError {
    pub error: io::Error,
    pub(crate) step: Option<SetupStep>,
}

impl From<io::Error> for SpawnError {
    fn from(error: io::Error) -> Self {
        Self { error, step: None }
    }
}

impl std::fmt::Display for SpawnError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if let Some(step) = self.step {
            write!(f, "{step:?}: ")?;
        }
        self.error.fmt(f)
    }
}

impl std::error::Error for SpawnError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.error)
    }
}

pub struct Spawned {
    pub process: Process,
    pub stdin: Option<OwnedFd>,
    pub stdout: Option<OwnedFd>,
    pub stderr: Option<OwnedFd>,
}

struct Child {
    pid: libc::pid_t,
    fd: OwnedFd,
    disposition: Disposition,
    waiter: Option<(crate::tasks::Outside, u64)>,
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum Disposition {
    Live,
    Reaped,
    Released,
    Orphan,
}

#[derive(Default)]
struct Registry {
    children: Vec<Child>,
    spawn: Option<(SpawnInput, Option<SetupStep>)>,
    result: Option<Result<Started, SpawnError>>,
    stopping: bool,
    #[cfg(test)]
    orphans: Vec<(libc::pid_t, bool)>,
}

struct Shared {
    registry: Mutex<Registry>,
    completed: Condvar,
    change: Wake,
    poller: Selector,
}

/// Owns the thread that checks launch credentials, creates direct children,
/// and reaps released children. Drop completes orderly process cleanup.
pub struct Supervisor {
    shared: Arc<Shared>,
    spawn_slot: Mutex<()>,
    thread: Option<JoinHandle<()>>,
}

impl Supervisor {
    /// The launcher supplies its startup tests. They run on the child-creating
    /// thread before it makes the run non-dumpable and enables subreaping.
    pub fn start(probe: fn() -> io::Result<()>) -> io::Result<Self> {
        let poller = Selector::new()?;
        let change = Wake::new(&poller, 0)?;
        let shared = Arc::new(Shared {
            registry: Mutex::new(Registry::default()),
            completed: Condvar::new(),
            change,
            poller,
        });
        let state = shared.clone();
        let (ready, initialized) = std::sync::mpsc::sync_channel(0);
        let thread = thread::Builder::new()
            .name("hirsel-exec".into())
            .spawn(move || {
                let started = start_thread(probe);
                let running = started.is_ok();
                if ready.send(started).is_ok() && running {
                    state.run();
                }
            })?;
        let outcome = initialized.recv().expect("Exec supervisor startup");
        if let Err(error) = outcome {
            thread.join().expect("Exec supervisor startup");
            return Err(error);
        }
        Ok(Self {
            shared,
            spawn_slot: Mutex::new(()),
            thread: Some(thread),
        })
    }

    pub fn spawn(&self, input: SpawnInput) -> Result<Spawned, SpawnError> {
        self.spawn_with(input, None)
    }

    pub(crate) fn spawn_with(
        &self,
        input: SpawnInput,
        failure: Option<SetupStep>,
    ) -> Result<Spawned, SpawnError> {
        // The spawner thread starts the child; this unit waits off the slot.
        crate::units::off_slot(crate::units::HostCall::Bounded, || {
            self.spawn_now(input, failure)
        })
    }

    fn spawn_now(
        &self,
        input: SpawnInput,
        failure: Option<SetupStep>,
    ) -> Result<Spawned, SpawnError> {
        let _slot = self.spawn_slot.lock().unwrap();
        let mut registry = self.shared.registry.lock().unwrap();
        registry.spawn = Some((input, failure));
        self.shared.wake();
        let mut registry = self
            .shared
            .completed
            .wait_while(registry, |r| r.result.is_none())
            .unwrap();
        let Started {
            pidfd: fd,
            pipes: [stdin, stdout, stderr],
        } = registry.result.take().unwrap()?;
        Ok(Spawned {
            process: Process {
                shared: self.shared.clone(),
                fd,
                termination: None,
            },
            stdin,
            stdout,
            stderr,
        })
    }

    #[cfg(test)]
    pub(crate) fn child_pids(&self) -> Vec<libc::pid_t> {
        self.shared
            .registry
            .lock()
            .unwrap()
            .children
            .iter()
            .map(|child| child.pid)
            .collect()
    }

    #[cfg(test)]
    pub(crate) fn orphan_checks(&self) -> Vec<(libc::pid_t, bool)> {
        self.shared.registry.lock().unwrap().orphans.clone()
    }
}

impl Drop for Supervisor {
    fn drop(&mut self) {
        self.shared.registry.lock().unwrap().stopping = true;
        self.shared.wake();
        self.thread.take().unwrap().join().expect("Exec supervisor");
    }
}

/// A single direct child. Only this owner may reap it before release.
pub struct Process {
    shared: Arc<Shared>,
    fd: RawFd,
    termination: Option<Termination>,
}

impl Process {
    pub fn cached(&self) -> Option<Termination> {
        self.termination
    }

    /// The descriptor remains open until this process is dropped or its
    /// supervisor shuts down. A reactor may observe it while waiting.
    pub(crate) fn pidfd(&self) -> RawFd {
        self.fd
    }

    pub fn try_wait(&mut self) -> io::Result<Option<Termination>> {
        self.wait_or_park(None)
    }

    pub(crate) fn wait_or_park(&mut self, token: Option<u64>) -> io::Result<Option<Termination>> {
        if self.termination.is_some() {
            return Ok(self.termination);
        }
        let mut registry = self.shared.registry.lock().unwrap();
        let child = direct(&mut registry, self.pidfd())?;
        if let Some(status) = wait(child.fd.as_raw_fd(), libc::WNOHANG)? {
            child.waiter = None;
            child.disposition = Disposition::Reaped;
            self.termination = Some(status);
            self.shared.wake();
        } else if let Some(token) = token {
            child.waiter = Some((crate::tasks::Outside::begin(), token));
        }
        Ok(self.termination)
    }

    pub(crate) fn withdraw_wait(&self) {
        let mut registry = self.shared.registry.lock().unwrap();
        if let Ok(child) = direct(&mut registry, self.pidfd()) {
            child.waiter = None;
        }
    }

    pub fn signal(&mut self, signal: Signal) -> io::Result<()> {
        if self.termination.is_some() {
            return Ok(());
        }
        let mut registry = self.shared.registry.lock().unwrap();
        let child = direct(&mut registry, self.pidfd())?;
        send(child.fd.as_raw_fd(), signal)
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        let mut registry = self.shared.registry.lock().unwrap();
        let mut stop = None;
        if let Ok(child) = direct(&mut registry, self.fd) {
            if child.disposition == Disposition::Live {
                if let Err(s) = release(child) {
                    stop = Some(s);
                }
            } else {
                registry
                    .children
                    .retain(|child| child.fd.as_raw_fd() != self.fd);
            }
            self.shared.wake();
        }
        drop(registry);
        if let Some(s) = stop {
            hirsel_rt_kernel::run_stop::record(s);
        }
    }
}

fn direct(registry: &mut Registry, fd: RawFd) -> io::Result<&mut Child> {
    if registry.stopping {
        return Err(io::Error::from_raw_os_error(libc::ECHILD));
    }
    registry
        .children
        .iter_mut()
        .find(|child| child.fd.as_raw_fd() == fd)
        .ok_or_else(|| io::Error::from_raw_os_error(libc::ECHILD))
}

fn start_thread(probe: fn() -> io::Result<()>) -> io::Result<()> {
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

impl Shared {
    fn wake(&self) {
        self.change.wake();
    }

    fn run(&self) {
        loop {
            let mut events = [Event::EMPTY; 16];
            let count = match self.poller.wait(&mut events, None) {
                Ok(count) => count,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(_) => {
                    hirsel_rt_kernel::run_stop::record(
                        hirsel_rt_kernel::run_stop::Stop::from_static(b"ExecSupervisor"),
                    );
                    return;
                }
            };
            if events[..count].iter().any(|e| e.token() == 0) {
                // Only this thread takes the pending wake.
                self.change.reset();
            }
            let mut registry = self.registry.lock().unwrap();
            let mut ready: [_; 16] = std::array::from_fn(|_| None);
            for (event, slot) in events[..count].iter().zip(&mut ready) {
                if let Some(fd) = event.token().checked_sub(1)
                    && let Some(child) = registry
                        .children
                        .iter_mut()
                        .find(|child| child.fd.as_raw_fd() as u64 == fd)
                {
                    *slot = child.waiter.take();
                }
            }
            if ready.iter().any(Option::is_some) {
                // A scheduler may hold its ready queue while entering a callback.
                drop(registry);
                for (outside, token) in ready.into_iter().flatten() {
                    outside.complete(token);
                }
                registry = self.registry.lock().unwrap();
            }
            if let Some((input, failure)) = registry.spawn.take() {
                let started = self.clone_child(&mut registry, input, failure);
                drop(registry);
                let result = self.finish_spawn(started);
                registry = self.registry.lock().unwrap();
                registry.result = Some(result);
                self.completed.notify_one();
            }

            if registry.stopping {
                let mut stop = None;
                for child in &mut registry.children {
                    if child.disposition == Disposition::Live
                        && let Err(s) = release(child)
                    {
                        stop = Some(s);
                        break;
                    }
                }
                if let Some(s) = stop {
                    drop(registry);
                    hirsel_rt_kernel::run_stop::record(s);
                    return;
                }
            }
            let stopping = registry.stopping;
            let mut reap_stop = None;
            registry.children.retain(|child| match child.disposition {
                Disposition::Live => true,
                Disposition::Reaped => !stopping,
                Disposition::Released => match wait(child.fd.as_raw_fd(), libc::WNOHANG) {
                    Ok(done) => done.is_none(),
                    Err(_) => {
                        reap_stop =
                            Some(hirsel_rt_kernel::run_stop::Stop::from_static(b"ExecReap"));
                        false
                    }
                },
                Disposition::Orphan => {
                    matches!(wait(child.fd.as_raw_fd(), libc::WNOHANG), Ok(None))
                }
            });
            if let Some(s) = reap_stop {
                drop(registry);
                hirsel_rt_kernel::run_stop::record(s);
                return;
            }
            self.adopt_orphans(&mut registry);
            if stopping
                && !registry
                    .children
                    .iter()
                    .any(|child| child.disposition == Disposition::Released)
            {
                return;
            }
        }
    }

    fn clone_child(
        &self,
        registry: &mut Registry,
        input: SpawnInput,
        failure: Option<SetupStep>,
    ) -> Result<Starting, SpawnError> {
        registry
            .children
            .try_reserve(1)
            .map_err(|_| io::Error::from_raw_os_error(libc::ENOMEM))?;
        if let Some(pin) = input.pin {
            pin.verify(&input.image).map_err(|error| SpawnError {
                error,
                step: Some(SetupStep::Exec),
            })?;
        }
        let (reader, writer) = pipe()?;
        let mut streams = Streams::new(input.piped)?;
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
            unsafe { execute(fds, run, program, argv.as_ptr(), envp.as_ptr(), failure) }
        }
        check(pid)?;
        // SAFETY: CLONE_PIDFD transfers a fresh descriptor to the parent.
        let fd = unsafe { OwnedFd::from_raw_fd(pidfd) };
        let monitored = self.poller.add_exit(fd.as_fd(), pidfd as u64 + 1);
        registry.children.push(Child {
            pid: pid as libc::pid_t,
            fd,
            disposition: Disposition::Live,
            waiter: None,
        });
        drop(writer);
        let pipes = mem::take(&mut streams.parent);
        Ok(Starting {
            pidfd,
            reader,
            pipes,
            monitored,
        })
    }

    fn finish_spawn(&self, starting: Result<Starting, SpawnError>) -> Result<Started, SpawnError> {
        let Starting {
            pidfd,
            reader,
            pipes,
            monitored,
        } = starting?;
        let error = match monitored {
            Ok(()) => match read_report(reader) {
                Ok(None) => return Ok(Started { pidfd, pipes }),
                Ok(Some(error)) => error,
                Err(error) => {
                    let _ = send(pidfd, Signal::Kill);
                    error.into()
                }
            },
            Err(error) => {
                let _ = send(pidfd, Signal::Kill);
                error.into()
            }
        };
        // No Process was issued. Only this thread can reap this child.
        if wait(pidfd, 0).is_err() {
            hirsel_rt_kernel::run_stop::record(hirsel_rt_kernel::run_stop::Stop::from_static(
                b"ExecReap",
            ));
        }
        self.registry
            .lock()
            .unwrap()
            .children
            .retain(|child| child.fd.as_raw_fd() != pidfd);
        Err(error)
    }

    fn adopt_orphans(&self, registry: &mut Registry) {
        let Ok(tasks) = fs::read_dir("/proc/self/task") else {
            return;
        };
        for task in tasks.flatten() {
            let Ok(list) = fs::read_to_string(task.path().join("children")) else {
                continue;
            };
            for pid in list
                .split_ascii_whitespace()
                .filter_map(|pid| pid.parse::<libc::pid_t>().ok())
            {
                if registry.children.iter().any(|child| child.pid == pid)
                    || registry.children.try_reserve(1).is_err()
                {
                    continue;
                }
                // SAFETY: the pid is only used to acquire a candidate fd.
                let Ok(fd) =
                    owned(unsafe { libc::syscall(libc::SYS_pidfd_open, pid, 0u32) } as i32)
                else {
                    continue;
                };
                let parent = wait(fd.as_raw_fd(), libc::WNOHANG | libc::WNOWAIT).is_ok();
                if !parent {
                    continue;
                }
                #[cfg(test)]
                registry.orphans.push((pid, parent));
                if send(fd.as_raw_fd(), Signal::Kill).is_err() {
                    continue;
                }
                match wait(fd.as_raw_fd(), libc::WNOHANG) {
                    Ok(None)
                        if self
                            .poller
                            .add_exit(fd.as_fd(), fd.as_raw_fd() as u64 + 1)
                            .is_ok() =>
                    {
                        registry.children.push(Child {
                            pid,
                            fd,
                            disposition: Disposition::Orphan,
                            waiter: None,
                        });
                    }
                    _ => {}
                }
            }
        }
    }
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

struct Started {
    pidfd: RawFd,
    pipes: [Option<OwnedFd>; 3],
}

struct Starting {
    pidfd: RawFd,
    reader: OwnedFd,
    pipes: [Option<OwnedFd>; 3],
    monitored: io::Result<()>,
}

fn release(child: &mut Child) -> Result<(), hirsel_rt_kernel::run_stop::Stop> {
    child.waiter = None;
    if let Err(error) = send(child.fd.as_raw_fd(), Signal::Kill)
        && error.raw_os_error() != Some(libc::ESRCH)
    {
        return Err(hirsel_rt_kernel::run_stop::Stop::from_static(b"ExecKill"));
    }
    child.disposition = Disposition::Released;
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
    fn new([stdin, stdout, stderr]: [bool; 3]) -> io::Result<Self> {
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

fn read_report(reader: OwnedFd) -> io::Result<Option<SpawnError>> {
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
    let (step, error) = report.split_at(4);
    let step = match i32::from_ne_bytes(step.try_into().unwrap()) {
        1 => SetupStep::Stdio,
        2 => SetupStep::Cwd,
        3 => SetupStep::Close,
        4 => SetupStep::Signals,
        5 => SetupStep::Exec,
        _ => return Err(io::Error::from_raw_os_error(libc::EIO)),
    };
    Ok(Some(SpawnError {
        error: io::Error::from_raw_os_error(i32::from_ne_bytes(error.try_into().unwrap())),
        step: Some(step),
    }))
}

// The child runs on an inherited stack without access to the spawning
// process's locks, allocator or thread runtime. These helpers make only
// Linux syscalls or async-signal-safe libc calls and never unwind.
unsafe fn execute(
    mut fds: [RawFd; 5],
    run: libc::pid_t,
    program: *const libc::c_char,
    argv: *const *const libc::c_char,
    envp: *const *const libc::c_char,
    failure: Option<SetupStep>,
) -> ! {
    unsafe {
        let mut report = fds[0];
        inject(report, SetupStep::Stdio, failure);
        for (i, fd) in fds.iter_mut().enumerate() {
            if *fd <= 2 {
                let moved = libc::fcntl(*fd, libc::F_DUPFD_CLOEXEC, 3);
                if moved < 0 {
                    failed(report, SetupStep::Stdio, errno());
                }
                *fd = moved;
                if i == 0 {
                    report = moved;
                }
            }
        }
        let [report, cwd, stdin, stdout, stderr] = fds;
        for (fd, target) in [(stdin, 0), (stdout, 1), (stderr, 2)] {
            if libc::dup3(fd, target, 0) < 0 {
                failed(report, SetupStep::Stdio, errno());
            }
        }

        inject(report, SetupStep::Cwd, failure);
        if libc::fchdir(cwd) < 0 {
            failed(report, SetupStep::Cwd, errno());
        }

        inject(report, SetupStep::Close, failure);
        let keep = report as u32;
        for (first, last) in [(3, keep - 1), (keep + 1, u32::MAX)] {
            if first <= last && libc::syscall(libc::SYS_close_range, first, last, 0u32) < 0 {
                failed(report, SetupStep::Close, errno());
            }
        }

        inject(report, SetupStep::Signals, failure);
        // Linux x86_64 and aarch64 kernel sigaction: zero handler is SIG_DFL.
        // Use the kernel ABI to include 32 and 33, which glibc reserves and
        // refuses to reset. All fields, including restorer and mask, are zero.
        let action = [0u64; 4];
        for signal in 1..=64 {
            if signal != libc::SIGKILL
                && signal != libc::SIGSTOP
                && libc::syscall(
                    libc::SYS_rt_sigaction,
                    signal,
                    action.as_ptr(),
                    std::ptr::null::<u8>(),
                    8usize,
                ) < 0
            {
                failed(report, SetupStep::Signals, errno());
            }
        }
        if libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) < 0
            || libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL, 0, 0, 0) < 0
        {
            failed(report, SetupStep::Signals, errno());
        }
        if libc::getppid() != run {
            failed(report, SetupStep::Signals, libc::ECHILD);
        }
        let empty = 0u64;
        if libc::syscall(
            libc::SYS_rt_sigprocmask,
            libc::SIG_SETMASK,
            &raw const empty,
            std::ptr::null::<u8>(),
            8usize,
        ) < 0
        {
            failed(report, SetupStep::Signals, errno());
        }

        inject(report, SetupStep::Exec, failure);
        libc::execve(program, argv, envp);
        failed(report, SetupStep::Exec, errno());
    }
}

unsafe fn inject(report: RawFd, step: SetupStep, failure: Option<SetupStep>) {
    if failure == Some(step) {
        unsafe { failed(report, step, libc::EIO) }
    }
}

unsafe fn failed(report: RawFd, step: SetupStep, error: libc::c_int) -> ! {
    let message = SetupReport {
        step: step as i32,
        errno: error,
    };
    // SAFETY: the pipe writer is pinned; the fixed record fits in PIPE_BUF.
    unsafe {
        while libc::write(
            report,
            (&raw const message).cast(),
            mem::size_of_val(&message),
        ) < 0
            && errno() == libc::EINTR
        {}
        libc::_exit(127);
    }
}
