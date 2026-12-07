//! Stream child custody shared by the standalone and helper supervisors.
use super::exec::{Identity, Platform, start_thread};
use hirsel_rt_kernel::Joined;
use hirsel_rt_kernel::{run_stop, tasks::Outside};
use hirsel_rt_reactor::ready::{Event, Selector, Wake};
use std::{
    ffi::{CStr, CString},
    io,
    os::fd::OwnedFd,
    sync::{
        Arc, Condvar, Mutex, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
    time::Duration,
};

/// The launcher's resolved inputs, constructed after issue. The image is the
/// verified real path of the executable on disk.
pub struct SpawnInput {
    pub image: Arc<CStr>,
    pub pin: Option<hirsel_core_net::exec::ImagePin>,
    pub cwd: OwnedFd,
    pub argv: Vec<CString>,
    pub envp: Vec<CString>,
    pub io: hirsel_core_net::exec::ChildIo,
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
    pub(super) fn number(self) -> i32 {
        match self {
            Self::Int => libc::SIGINT,
            Self::Term => libc::SIGTERM,
            Self::Kill => libc::SIGKILL,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(i32)]
pub enum SetupStep {
    Stdio = 1,
    Cwd,
    Close,
    Signals,
    Exec,
    Terminal,
    #[cfg(feature = "unit-check")]
    Watch,
    /// Fail the supervisor's next poller wait while the spawn is pending.
    #[cfg(feature = "unit-check")]
    Poller,
}

#[derive(Debug)]
pub struct SpawnError {
    pub error: io::Error,
    pub step: Option<SetupStep>,
}

impl SpawnError {
    /// The supervisor thread has exited and no longer launches or reaps.
    fn gone() -> Self {
        io::Error::from_raw_os_error(libc::ECHILD).into()
    }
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

pub(crate) struct Birth {
    #[cfg(target_os = "macos")]
    pub(crate) setup: Result<(), SpawnError>,
    pub(crate) identity: Identity,
    pub(crate) pipes: [Option<OwnedFd>; 3],
    #[cfg(target_os = "linux")]
    pub(crate) report: OwnedFd,
}

struct Lease {
    id: u64,
    released: AtomicBool,
}

enum Phase {
    Pending,
    Owned(Option<Termination>),
    Releasing { direct_fallback: bool },
    Retired,
}

trait ChildIdentity {
    fn wait(&self, options: i32) -> io::Result<Option<Termination>>;
    fn kill_direct(&self) -> io::Result<()>;
    fn signal_group(&self, signal: Signal) -> io::Result<()>;
}

impl ChildIdentity for Identity {
    fn wait(&self, options: i32) -> io::Result<Option<Termination>> {
        self.wait(options)
    }
    fn kill_direct(&self) -> io::Result<()> {
        self.kill_direct()
    }
    fn signal_group(&self, signal: Signal) -> io::Result<()> {
        signal_group(self.pid, signal)
    }
}

struct Child<I = Identity> {
    lease: Arc<Lease>,
    identity: I,
    phase: Phase,
    waiter: Option<(Outside, u64)>,
    exit_hint: bool,
    rollback: Option<SpawnError>,
}

#[derive(Default)]
struct Registry {
    next: u64,
    children: Vec<Child>,
    spawn: Option<(SpawnInput, Option<SetupStep>)>,
    result: Option<Result<Spawned, SpawnError>>,
    stopping: bool,
    /// Set by the supervisor thread on every exit, unwind included.
    gone: bool,
    #[cfg(target_os = "linux")]
    adopted: super::linux::exec::Adopted,
}

#[cfg(any(target_os = "macos", feature = "unit-check"))]
pub(crate) fn darwin_watch_hint(result: io::Result<()>) -> io::Result<bool> {
    match result {
        Ok(()) => Ok(false),
        Err(error) if error.raw_os_error() == Some(libc::ESRCH) => Ok(true),
        Err(error) => Err(error),
    }
}

fn exit_event<I>(children: &mut [Child<I>], token: u64) {
    if let Some(child) = children.iter_mut().find(|c| c.lease.id == token) {
        child.exit_hint = true;
    }
}

impl Registry {
    fn owned(&mut self, id: u64) -> io::Result<&mut Child> {
        self.children
            .iter_mut()
            .find(|c| {
                c.lease.id == id
                    && matches!(c.phase, Phase::Owned(_))
                    && !self.stopping
                    && !self.gone
            })
            .ok_or_else(|| io::Error::from_raw_os_error(libc::ECHILD))
    }
}

struct Shared {
    registry: Mutex<Registry>,
    completed: Condvar,
    change: Wake,
    poller: Selector,
    platform: Platform,
}

pub struct Supervisor {
    shared: Arc<Shared>,
    spawn_slot: Mutex<()>,
    thread: Option<JoinHandle<()>>,
}

impl Supervisor {
    pub fn start(probe: fn() -> io::Result<()>) -> io::Result<Self> {
        let poller = Selector::new()?;
        let shared = Arc::new(Shared {
            change: Wake::new(&poller, 0)?,
            poller,
            platform: Platform::new()?,
            completed: Condvar::new(),
            registry: Mutex::default(),
        });
        let owner = shared.clone();
        let (ready, initialized) = std::sync::mpsc::sync_channel(0);
        let thread = thread::Builder::new()
            .name("hirsel-exec".into())
            .spawn(move || {
                let result = start_thread(probe);
                let running = result.is_ok();
                if ready.send(result).is_ok() && running {
                    owner.run();
                }
            })?;
        if let Err(error) = initialized
            .recv()
            .unwrap_or_else(|_| Err(io::Error::from_raw_os_error(libc::EIO)))
        {
            thread.joined();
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

    pub fn spawn_with(
        &self,
        input: SpawnInput,
        failure: Option<SetupStep>,
    ) -> Result<Spawned, SpawnError> {
        hirsel_rt_kernel::units::off_slot(hirsel_rt_kernel::units::HostCall::Bounded, || {
            let _slot = self
                .spawn_slot
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            let mut registry = self
                .shared
                .registry
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            if registry.gone {
                return Err(SpawnError::gone());
            }
            registry.spawn = Some((input, failure));
            self.shared.change.wake();
            self.shared
                .completed
                .wait_while(registry, |r| r.result.is_none() && !r.gone)
                .unwrap_or_else(PoisonError::into_inner)
                .result
                .take()
                .unwrap_or_else(|| Err(SpawnError::gone()))
        })
    }

    #[cfg(all(feature = "unit-check", target_os = "linux"))]
    pub fn child_pids(&self) -> Vec<libc::pid_t> {
        self.shared
            .registry
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .children
            .iter()
            .map(|c| c.identity.pid)
            .collect()
    }
    #[cfg(all(feature = "unit-check", target_os = "linux"))]
    pub fn orphan_checks(&self) -> Vec<(libc::pid_t, bool)> {
        self.shared
            .registry
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .adopted
            .checks
            .clone()
    }
}

impl Drop for Supervisor {
    fn drop(&mut self) {
        self.shared
            .registry
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .stopping = true;
        self.shared.change.wake();
        #[expect(
            clippy::unwrap_used,
            reason = "a Supervisor holds its thread until drop"
        )]
        let owner = self.thread.take().unwrap();
        hirsel_rt_kernel::units::off_slot(hirsel_rt_kernel::units::HostCall::Bounded, || {
            owner.joined()
        });
    }
}

pub struct Process {
    shared: Arc<Shared>,
    lease: Arc<Lease>,
    #[cfg(target_os = "linux")]
    fd: std::os::fd::RawFd,
}

impl Process {
    #[cfg(target_os = "linux")]
    pub fn pidfd(&self) -> std::os::fd::RawFd {
        self.fd
    }

    pub fn try_wait(&mut self) -> io::Result<Option<Termination>> {
        self.wait_or_park(None)
    }

    pub(crate) fn wait_or_park(&mut self, token: Option<u64>) -> io::Result<Option<Termination>> {
        let mut registry = self
            .shared
            .registry
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let child = registry.owned(self.lease.id)?;
        match child.observe() {
            Ok(None) => {
                if let Some(token) = token {
                    let waiter = child
                        .waiter
                        .get_or_insert_with(|| (Outside::begin(), token));
                    debug_assert_eq!(waiter.1, token);
                }
                Ok(None)
            }
            Ok(status) => Ok(status),
            Err(error) => {
                drop(registry);
                self.shared.change.wake();
                run_stop::record(run_stop::Stop::from_static(b"ExecObserve"));
                Err(error)
            }
        }
    }

    pub(crate) fn withdraw_wait(&self) {
        let waiter = self
            .shared
            .registry
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .owned(self.lease.id)
            .ok()
            .and_then(|child| child.waiter.take());
        drop(waiter);
    }

    pub fn signal(&mut self, signal: Signal) -> io::Result<()> {
        let mut registry = self
            .shared
            .registry
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let child = registry.owned(self.lease.id)?;
        child.signal(signal)
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        self.lease.released.store(true, Ordering::Release);
        self.shared.change.wake();
    }
}

fn signal_group(pid: libc::pid_t, signal: Signal) -> io::Result<()> {
    assert!(pid > 1);
    // SAFETY: the owner has exclusive reap custody until this syscall returns.
    if unsafe { libc::kill(-pid, signal.number()) } == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

impl<I: ChildIdentity> Child<I> {
    fn signal(&self, signal: Signal) -> io::Result<()> {
        if !matches!(self.phase, Phase::Owned(_)) {
            return Err(io::Error::from_raw_os_error(libc::ECHILD));
        }
        match self.identity.signal_group(signal) {
            Err(error) if error.raw_os_error() == Some(libc::ESRCH) => Ok(()),
            result => result,
        }
    }

    fn observe(&mut self) -> io::Result<Option<Termination>> {
        let Phase::Owned(cached) = &mut self.phase else {
            return Err(io::Error::from_raw_os_error(libc::ECHILD));
        };
        if cached.is_none() {
            match self.identity.wait(libc::WNOWAIT | libc::WNOHANG) {
                Ok(status) => *cached = status,
                Err(error) => {
                    if error.raw_os_error() == Some(libc::ECHILD) {
                        self.phase = Phase::Retired;
                    }
                    return Err(error);
                }
            }
        }
        Ok(*cached)
    }

    fn release(&mut self) {
        // Keep the group result independent from the direct child's wait status.
        let group = self.identity.signal_group(Signal::Kill);
        self.phase = Phase::Releasing {
            direct_fallback: group.is_err(),
        };
    }

    fn advance(&mut self, stopping: bool) -> io::Result<bool> {
        match self.phase {
            Phase::Pending => {
                // A failed launch could still be between clone and setsid. Stop the
                // exact child before sweeping its possible group.
                if self.identity.wait(libc::WNOWAIT | libc::WNOHANG)?.is_none() {
                    let _ = self.identity.kill_direct();
                    return Ok(true);
                }
                self.release();
            }
            Phase::Owned(_) if stopping || self.lease.released.load(Ordering::Acquire) => {
                self.release()
            }
            Phase::Owned(None) if self.exit_hint => return Ok(self.observe()?.is_none()),
            _ => {}
        }
        if let Phase::Releasing { direct_fallback } = &mut self.phase {
            if *direct_fallback && self.identity.wait(libc::WNOWAIT | libc::WNOHANG)?.is_none() {
                *direct_fallback = self.identity.kill_direct().is_err();
            }
            if self.identity.wait(libc::WNOHANG)?.is_some() {
                self.phase = Phase::Retired;
            } else {
                return Ok(true);
            }
        }
        Ok(false)
    }
}

/// Releases spawners and waiters on every exit of the supervisor thread,
/// unwind included: a pending or later spawn fails, and a parked wait wakes
/// to find its child out of custody.
struct Gone<'a>(&'a Shared);

impl Drop for Gone<'_> {
    fn drop(&mut self) {
        let mut registry = self
            .0
            .registry
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        registry.gone = true;
        drop(registry.spawn.take());
        let waiters: Vec<_> = registry
            .children
            .iter_mut()
            .filter_map(|child| child.waiter.take())
            .collect();
        drop(registry);
        self.0.completed.notify_all();
        for (outside, token) in waiters {
            outside.complete(token);
        }
    }
}

impl Shared {
    fn run(self: Arc<Self>) {
        let _gone = Gone(&self);
        let mut timeout = None;
        #[cfg(feature = "unit-check")]
        let mut fail_wait = false;
        loop {
            let mut events = [Event::EMPTY; 16];
            #[cfg(feature = "unit-check")]
            let waited = if fail_wait {
                Err(io::Error::from_raw_os_error(libc::EIO))
            } else {
                self.poller.wait(&mut events, timeout)
            };
            #[cfg(not(feature = "unit-check"))]
            let waited = self.poller.wait(&mut events, timeout);
            let count = match waited {
                Ok(count) => count,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                // `Gone` fails the pending and later spawns; a parked wait
                // then stops its own run with `ExecObserve`.
                Err(_) => return,
            };
            let mut registry = self
                .registry
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            for event in &events[..count] {
                if event.token() == 0 {
                    self.change.reset();
                } else {
                    exit_event(&mut registry.children, event.token());
                }
            }
            if let Some((input, failure)) = registry.spawn.take() {
                #[cfg(feature = "unit-check")]
                if failure == Some(SetupStep::Poller) {
                    registry.spawn = Some((input, failure));
                    fail_wait = true;
                    continue;
                }
                drop(registry);
                let result = self.start_launch(input, failure);
                registry = self
                    .registry
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if let Some(result) = result {
                    registry.result = Some(result);
                    self.completed.notify_one();
                }
            }
            let stopping = registry.stopping;
            let mut retry = false;
            let mut failed = false;
            let mut ready = Vec::new();
            let mut rollback = None;
            registry.children.retain_mut(|child| {
                match child.advance(stopping) {
                    Ok(again) => retry |= again,
                    Err(error) => {
                        failed = true;
                        if error.raw_os_error() == Some(libc::ECHILD) {
                            child.phase = Phase::Retired;
                        } else {
                            retry = true;
                        }
                    }
                }
                if !matches!(child.phase, Phase::Owned(None))
                    && let Some(waiter) = child.waiter.take()
                {
                    ready.push(waiter);
                }
                if matches!(child.phase, Phase::Retired) {
                    if child.rollback.is_some() {
                        rollback = child.rollback.take();
                    }
                    false
                } else {
                    true
                }
            });
            if let Some(error) = rollback {
                registry.result = Some(Err(error));
                self.completed.notify_one();
            }
            let drained = registry.children.is_empty();
            #[cfg(target_os = "linux")]
            let drained = {
                let Registry {
                    children,
                    adopted,
                    next,
                    ..
                } = &mut *registry;
                retry |= adopted.scan(&self.poller, next, |pid| {
                    children
                        .iter()
                        .find(|c| c.identity.pid == pid)
                        .map(|c| matches!(c.phase, Phase::Owned(_)))
                });
                drained && adopted.is_empty() && !retry
            };
            drop(registry);
            for (outside, token) in ready {
                outside.complete(token);
            }
            if failed {
                run_stop::record(run_stop::Stop::from_static(b"ExecCustody"));
            }
            if drained && stopping {
                return;
            }
            timeout = retry.then(|| {
                (timeout.unwrap_or(Duration::from_millis(1)) * 2).min(Duration::from_millis(64))
            });
        }
    }

    fn start_launch(
        self: &Arc<Self>,
        input: SpawnInput,
        failure: Option<SetupStep>,
    ) -> Option<Result<Spawned, SpawnError>> {
        let mut registry = self
            .registry
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if registry.children.try_reserve(1).is_err() {
            return Some(Err(io::Error::from_raw_os_error(libc::ENOMEM).into()));
        }
        #[expect(
            clippy::expect_used,
            reason = "a u64 ordinal does not wrap in one process"
        )]
        let next = registry
            .next
            .checked_add(1)
            .expect("Exec ordinal exhausted");
        registry.next = next;
        let lease = Arc::new(Lease {
            id: registry.next,
            released: AtomicBool::new(false),
        });
        drop(registry);
        let birth = match self.platform.launch(input, failure) {
            Ok(birth) => birth,
            Err(error) => return Some(Err(error)),
        };
        let watch = birth.identity.watch(&self.poller, lease.id);
        #[cfg(target_os = "linux")]
        let watch =
            watch
                .map_err(SpawnError::from)
                .and_then(
                    |hint| match super::linux::exec::read_report(birth.report)? {
                        Some(error) => Err(error),
                        None => Ok(hint),
                    },
                );
        #[cfg(target_os = "macos")]
        let watch = birth.setup.and_then(|()| watch.map_err(SpawnError::from));
        #[cfg(feature = "unit-check")]
        let watch = watch.and_then(|hint| match failure {
            Some(SetupStep::Watch) => Err(SpawnError {
                error: io::Error::from_raw_os_error(libc::EIO),
                step: failure,
            }),
            _ => Ok(hint),
        });
        let mut child = Child {
            lease: lease.clone(),
            identity: birth.identity,
            phase: Phase::Pending,
            exit_hint: false,
            waiter: None,
            rollback: None,
        };
        let result = match watch {
            Ok(hint) => {
                child.phase = Phase::Owned(None);
                child.exit_hint = hint;
                let [stdin, stdout, stderr] = birth.pipes;
                Some(Ok(Spawned {
                    process: Process {
                        shared: self.clone(),
                        lease,
                        #[cfg(target_os = "linux")]
                        fd: std::os::fd::AsRawFd::as_raw_fd(&child.identity.fd),
                    },
                    stdin,
                    stdout,
                    stderr,
                }))
            }
            Err(error) => {
                child.rollback = Some(error);
                None
            }
        };
        self.registry
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .children
            .push(child);
        result
    }
}

#[cfg(feature = "unit-check")]
#[path = "exec_custody_tests.rs"]
pub(crate) mod checks;
