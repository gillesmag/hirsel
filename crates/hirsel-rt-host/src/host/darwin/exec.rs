//! Darwin Exec child creation and custody. Only the supervisor creates
//! children with `posix_spawn`. A terminal child finishes attachment in a
//! verified instance of the supervisor before executing the pinned image. A child
//! is named by its pid, which stays its own until this registry reaps it; the
//! registry lock orders every signal before the reap that frees the pid.
//!
//! Darwin limits against Linux: no subreaper, so a grandchild a child leaves
//! behind is not adopted; no parent-death signal, so a child outlives a
//! supervisor killed without unwinding; no non-dumpable flag.

use crate::host::exec_supervisor::Birth;
pub use crate::host::exec_supervisor::{
    Process, SetupStep, Signal, SpawnError, SpawnInput, Spawned, Supervisor, Termination,
};
use hirsel_core_net::ready::{Child as Watched, Selector};
use std::{
    ffi::CString,
    fs, io, mem,
    os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd},
};

/// `POSIX_SPAWN_SETSID` from `<spawn.h>`, not yet exported by the libc crate.
const POSIX_SPAWN_SETSID: libc::c_int = 0x0400;

const EXEC_HOST: &str = "Exec requires posix_spawn with confined opens (macOS 26 or later)";

pub(crate) struct Identity {
    pub(crate) pid: libc::pid_t,
}
impl Identity {
    pub(crate) fn watch(&self, selector: &Selector, id: u64) -> io::Result<bool> {
        crate::host::exec_supervisor::darwin_watch_hint(
            selector.add_exit(Watched::new(self.pid), id),
        )
    }

    pub(crate) fn wait(&self, options: i32) -> io::Result<Option<Termination>> {
        loop {
            // SAFETY: the registry exclusively owns the exact unreaped child.
            let mut info: libc::siginfo_t = unsafe { mem::zeroed() };
            if unsafe {
                libc::waitid(
                    libc::P_PID,
                    self.pid as _,
                    &mut info,
                    options | libc::WEXITED,
                )
            } == 0
            {
                if info.si_pid == 0 {
                    return Ok(None);
                }
                return Ok(Some(match info.si_code {
                    libc::CLD_EXITED => Termination::Exited(info.si_status as u8),
                    libc::CLD_KILLED | libc::CLD_DUMPED => {
                        Termination::Signalled(info.si_status as u8)
                    }
                    _ => return Err(io::Error::from_raw_os_error(libc::EIO)),
                }));
            }
            let error = io::Error::last_os_error();
            if error.kind() != io::ErrorKind::Interrupted {
                return Err(error);
            }
        }
    }

    pub(crate) fn kill_direct(&self) -> io::Result<()> {
        // SAFETY: the supervisor keeps the direct child unreaped through this call.
        check(unsafe { libc::kill(self.pid, libc::SIGKILL) })
    }
}

pub(crate) struct Platform {
    slots: Slots,
}
impl Platform {
    pub(crate) fn new() -> io::Result<Self> {
        Ok(Self {
            slots: Slots::new()?,
        })
    }
    pub(crate) fn launch(
        &self,
        input: SpawnInput,
        failure: Option<SetupStep>,
    ) -> Result<Birth, SpawnError> {
        if let Some(step) = failure {
            return Err(SpawnError {
                error: io::Error::from_raw_os_error(libc::EIO),
                step: Some(step),
            });
        }
        let mut streams = Streams::new(input.io)?;
        if let Some(pin) = input.pin {
            pin.verify(&input.image).map_err(|error| SpawnError {
                error,
                step: Some(SetupStep::Exec),
            })?;
        }
        let terminal = match input.io {
            hirsel_core_net::exec::ChildIo::Terminal { .. } => Some(
                super::exec_trampoline::Trampoline::new(&input.image, &input.argv, &input.envp)?,
            ),
            _ => None,
        };
        let (image, args, env) = match &terminal {
            Some(t) => (t.image.as_c_str(), &t.args, &t.slots),
            None => (&*input.image, &input.argv, &input.envp),
        };
        let argv = pointers(args)?;
        let envp = pointers(env)?;
        let [stdin, stdout, stderr] = &streams.child;
        let low = self.slots.hold(
            [stdin, stdout, stderr, &input.cwd],
            terminal.as_ref().map(|t| &t.child),
        )?;
        let mut actions = Actions::new()?;
        for (&slot, target) in low.0.slots[..3].iter().zip(0..) {
            // SAFETY: the actions object is initialized; the slot holds a stream.
            spawned(unsafe {
                libc::posix_spawn_file_actions_adddup2(&mut actions.0, slot, target)
            })?;
        }
        // SAFETY: as above; the slot holds the directory through the spawn.
        spawned(unsafe {
            libc::posix_spawn_file_actions_addfchdir(&mut actions.0, low.0.slots[3])
        })?;
        if terminal.is_some() {
            spawned(unsafe {
                libc::posix_spawn_file_actions_adddup2(&mut actions.0, low.0.slots[4], 3)
            })?;
        }
        let attributes = Attributes::new(terminal.is_some())?;
        let mut pid: libc::pid_t = 0;
        // SAFETY: path, argv and envp are NUL-terminated and pinned through
        // the call; the actions and attributes are initialized.
        let rc = unsafe {
            libc::posix_spawn(
                &mut pid,
                image.as_ptr(),
                &actions.0,
                &attributes.0,
                argv.as_ptr().cast(),
                envp.as_ptr().cast(),
            )
        };
        if rc != 0 {
            return Err(SpawnError {
                error: io::Error::from_raw_os_error(rc),
                step: Some(SetupStep::Exec),
            });
        }
        drop(low);
        let pipes = mem::take(&mut streams.parent);
        drop(streams);
        let setup = terminal.map_or(Ok(()), |t| t.finish(pid, &input.envp));
        Ok(Birth {
            setup,
            identity: Identity { pid },
            pipes,
        })
    }
}
/// Exec's startup checks: an unprivileged run with confined opens.
/// `posix_spawn` needs no probe.
pub(crate) fn probe() -> io::Result<()> {
    // SAFETY: the id getters have no failure mode.
    let uids = unsafe { [libc::getuid(), libc::geteuid(), libc::geteuid()] };
    if !crate::exec::unprivileged(uids, [0; 2], [0; 2]) {
        return Err(io::Error::other("Exec requires an unprivileged run"));
    }
    let beneath = fs::File::open(".").and_then(|root| {
        use std::os::fd::AsFd;
        hirsel_core_net::unix::open_beneath(root.as_fd(), c".", crate::host::path::DIRECTORY_HANDLE)
    });
    if beneath.is_err() {
        return Err(io::Error::other(EXEC_HOST));
    }
    Ok(())
}

pub(crate) fn start_thread(probe: fn() -> io::Result<()>) -> io::Result<()> {
    // Block signals on the supervisor thread, as the Linux provider does;
    // the child's mask is set explicitly at spawn. SIGCHLD must not
    // auto-reap our children.
    // SAFETY: the signal sets and actions are initialized before use.
    unsafe {
        let mut all: libc::sigset_t = mem::zeroed();
        libc::sigfillset(&mut all);
        let rc = libc::pthread_sigmask(libc::SIG_BLOCK, &all, std::ptr::null_mut());
        if rc != 0 {
            return Err(io::Error::from_raw_os_error(rc));
        }
    }
    keep_child_status()?;
    probe()
}

/// Keep an exited child waitable until its owner reaps it. A standalone
/// run needs this for its helper, and the helper needs it for each image.
pub(super) fn keep_child_status() -> io::Result<()> {
    // SAFETY: sigaction reads and installs an initialized disposition.
    unsafe {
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
    Ok(())
}

fn check(status: libc::c_int) -> io::Result<()> {
    if status < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

/// `posix_spawn*` calls return their errno rather than setting it.
fn spawned(rc: libc::c_int) -> io::Result<()> {
    if rc == 0 {
        Ok(())
    } else {
        Err(io::Error::from_raw_os_error(rc))
    }
}

fn owned(fd: RawFd) -> io::Result<OwnedFd> {
    check(fd)?;
    // SAFETY: this receives a freshly allocated file descriptor.
    Ok(unsafe { OwnedFd::from_raw_fd(fd) })
}

/// A close-on-exec pipe; under `POSIX_SPAWN_CLOEXEC_DEFAULT` only the
/// dup2 targets reach the child anyway.
fn pipe() -> io::Result<(OwnedFd, OwnedFd)> {
    let mut ends = [-1; 2];
    // SAFETY: pipe writes exactly two new descriptors.
    check(unsafe { libc::pipe(ends.as_mut_ptr()) })?;
    let ends = (owned(ends[0])?, owned(ends[1])?);
    for end in [&ends.0, &ends.1] {
        // SAFETY: a descriptor this call just created.
        check(unsafe { libc::fcntl(end.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC) })?;
    }
    Ok(ends)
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
        if !write {
            // EMB-3: suppress SIGPIPE on child stdin pipe writes per fd.
            const F_SETNOSIGPIPE: libc::c_int = 73;
            check(unsafe { libc::fcntl(parent.as_raw_fd(), F_SETNOSIGPIPE, 1) })?;
        }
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

/// `OPEN_MAX` in `<sys/syslimits.h>`; the libc crate does not export it.
const OPEN_MAX: RawFd = 10_240;

/// Descriptor numbers below `OPEN_MAX` (10,240), taken when the supervisor
/// starts, for stdio, the working directory and the report socket. Darwin's
/// `posix_spawn_file_actions_adddup2` and `addfchdir` refuse a descriptor at
/// or above `OPEN_MAX` with EBADF whatever `RLIMIT_NOFILE` allows, so a spawn
/// moves its streams and working directory into the slots first. Between
/// spawns every slot names `/dev/null`; the slots stay above 0..=3, so one
/// dup2 action cannot overwrite the source of a later one.
struct Slots {
    slots: [RawFd; 5],
    null: OwnedFd,
}

impl Slots {
    fn new() -> io::Result<Self> {
        // SAFETY: constant path and no creation flags.
        let null =
            owned(unsafe { libc::open(c"/dev/null".as_ptr(), libc::O_RDONLY | libc::O_CLOEXEC) })?;
        let reserve = || {
            // SAFETY: duplicates a live descriptor we own into a fresh one.
            let fd = owned(unsafe { libc::fcntl(null.as_raw_fd(), libc::F_DUPFD_CLOEXEC, 4) })?;
            if fd.as_raw_fd() >= OPEN_MAX {
                return Err(io::Error::from_raw_os_error(libc::EMFILE));
            }
            Ok(fd)
        };
        let owned = [reserve()?, reserve()?, reserve()?, reserve()?, reserve()?];
        Ok(Self {
            slots: owned.map(std::os::fd::IntoRawFd::into_raw_fd),
            null,
        })
    }

    /// Put `fds` in the slots until the guard drops. Only the supervisor
    /// thread spawns, so the slots have one user at a time.
    fn hold(&self, fds: [&OwnedFd; 4], report: Option<&OwnedFd>) -> io::Result<Held<'_>> {
        let held = Held(self);
        for (fd, &slot) in fds.into_iter().chain(report).zip(&self.slots) {
            // SAFETY: both descriptors are live; dup2 replaces only our slot.
            check(unsafe { libc::dup2(fd.as_raw_fd(), slot) })?;
            // SAFETY: the slot is ours; dup2 cleared its close-on-exec flag.
            check(unsafe { libc::fcntl(slot, libc::F_SETFD, libc::FD_CLOEXEC) })?;
        }
        Ok(held)
    }
}

impl Drop for Slots {
    fn drop(&mut self) {
        for &slot in &self.slots {
            // SAFETY: each slot is a descriptor this object owns.
            unsafe { libc::close(slot) };
        }
    }
}

/// Slots in use by one spawn. Drop points them back at `/dev/null`, so the
/// parent keeps no reference to the child's pipe ends or directory.
struct Held<'s>(&'s Slots);

impl Drop for Held<'_> {
    fn drop(&mut self) {
        for &slot in &self.0.slots {
            // SAFETY: both descriptors are ours; the slot stays open.
            if unsafe { libc::dup2(self.0.null.as_raw_fd(), slot) } < 0
                || unsafe { libc::fcntl(slot, libc::F_SETFD, libc::FD_CLOEXEC) } < 0
            {
                hirsel_rt_kernel::run_stop::record(hirsel_rt_kernel::run_stop::Stop::from_static(
                    b"ExecSlots",
                ));
            }
        }
    }
}

/// The spawn's file actions: stdio onto 0..=2 and the working directory.
struct Actions(libc::posix_spawn_file_actions_t);

impl Actions {
    fn new() -> io::Result<Self> {
        let mut actions = std::ptr::null_mut();
        // SAFETY: init allocates the opaque actions object.
        spawned(unsafe { libc::posix_spawn_file_actions_init(&mut actions) })?;
        Ok(Self(actions))
    }
}

impl Drop for Actions {
    fn drop(&mut self) {
        // SAFETY: initialized in `new` and destroyed once.
        unsafe { libc::posix_spawn_file_actions_destroy(&mut self.0) };
    }
}

/// The spawn's attributes: close every descriptor not named by an action,
/// start a new session, default every signal and clear the mask.
struct Attributes(libc::posix_spawnattr_t);

impl Attributes {
    fn new(suspended: bool) -> io::Result<Self> {
        let mut attributes = std::ptr::null_mut();
        // SAFETY: init allocates the opaque attributes object.
        spawned(unsafe { libc::posix_spawnattr_init(&mut attributes) })?;
        let mut this = Self(attributes);
        let flags = (if suspended {
            libc::POSIX_SPAWN_START_SUSPENDED
        } else {
            0
        }) | libc::POSIX_SPAWN_CLOEXEC_DEFAULT
            | POSIX_SPAWN_SETSID
            | libc::POSIX_SPAWN_SETSIGDEF
            | libc::POSIX_SPAWN_SETSIGMASK;
        // SAFETY: the sets are initialized before the attributes copy them.
        unsafe {
            let mut all: libc::sigset_t = mem::zeroed();
            let mut none: libc::sigset_t = mem::zeroed();
            libc::sigfillset(&mut all);
            libc::sigemptyset(&mut none);
            spawned(libc::posix_spawnattr_setflags(
                &mut this.0,
                flags as libc::c_short,
            ))?;
            spawned(libc::posix_spawnattr_setsigdefault(&mut this.0, &all))?;
            spawned(libc::posix_spawnattr_setsigmask(&mut this.0, &none))?;
        }
        Ok(this)
    }
}

impl Drop for Attributes {
    fn drop(&mut self) {
        // SAFETY: initialized in `new` and destroyed once.
        unsafe { libc::posix_spawnattr_destroy(&mut self.0) };
    }
}
