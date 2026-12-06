//! The live Process provider. A self-pipe relay takes Unix signal delivery into
//! the scheduler's ordinary provider readiness path.
#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unreachable
)]
use crate::{entry::ProcessOperations, provider::deliver};
use hirsel_rt_kernel::Joined;
use hirsel_rt_kernel::host::sys::{self, Notice};
use hirsel_rt_kernel::provider::{Outcome, Provider, Request, STEP_PENDING, Step, Wait};

use std::{
    collections::BTreeSet,
    io,
    sync::{
        Arc, Mutex,
        atomic::{AtomicI32, Ordering},
    },
    thread::{self, JoinHandle},
};

#[unsafe(no_mangle)]
pub static hirsel_core_os_process_ops: ProcessOperations = ProcessOperations {
    install: StopSignals::install,
};

const SIGNALS: [i32; 2] = [libc::SIGTERM, libc::SIGINT];
const DISARMED: i32 = -1;
const NOTIFYING: i32 = -2;
const RECEIVED: i32 = -3;
// A nonnegative value identifies the live relay notice's writer. During NOTIFYING
// the handler owns its write, so shutdown waits before closing the descriptor.
static SIGNAL_FD: AtomicI32 = AtomicI32::new(DISARMED);
static ACTIVE: Mutex<Option<Relay>> = Mutex::new(None);

#[derive(Default)]
struct State {
    stopped: bool,
    tokens: BTreeSet<u64>,
}

pub(crate) struct StopSignals {
    provider: Provider,
    /// Ends this user. A scoped grant's release also owns its stop state, so
    /// only Executions link that state's teardown.
    release: unsafe fn(&Provider),
    /// `provider.state` is one Execution's own stop state, a reference from
    /// `Arc::into_raw`. The process relay owns the shared one.
    scoped: bool,
}

/// The Process grant of an Execution that shares its process. Its host
/// requests the stop; no signal reaches it.
pub(crate) static EXECUTION_PROCESS_OPS: ProcessOperations = ProcessOperations {
    install: StopSignals::scoped,
};

/// Asks one Execution's Process grant to stop.
#[derive(Clone)]
pub struct StopRequest(Arc<Mutex<State>>);

impl StopRequest {
    /// Wakes every wait on the grant in `execution`, the one that holds it.
    pub fn request(&self, execution: &hirsel_rt_kernel::run_stop::Execution) {
        let tokens = {
            let mut state = self
                .0
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            state.stopped = true;
            std::mem::take(&mut state.tokens)
        };
        for token in tokens {
            hirsel_rt_kernel::readiness::ready_execution(&execution.generation.end, token);
        }
    }
}

impl StopSignals {
    fn scoped() -> io::Result<Self> {
        let state = Arc::new(Mutex::new(State::default()));
        Ok(Self {
            provider: Provider {
                state: Arc::into_raw(state).cast_mut().cast(),
                wait,
                issue: await_stop,
                resume: await_stop,
                abort,
                deliver,
            },
            // SAFETY: a scoped provider's state is the reference `scoped` took.
            release: |provider| unsafe {
                drop(Arc::from_raw(provider.state.cast::<Mutex<State>>()));
            },
            scoped: true,
        })
    }

    pub(crate) fn request(&self) -> Option<StopRequest> {
        let state = self.provider.state.cast::<Mutex<State>>().cast_const();
        // SAFETY: a scoped provider holds one reference until release.
        self.scoped.then(|| unsafe {
            Arc::increment_strong_count(state);
            StopRequest(Arc::from_raw(state))
        })
    }

    fn install() -> io::Result<Self> {
        // The relay's start and its lock wait off the slot. The relay keeps
        // `state` while this user holds it.
        let state =
            hirsel_rt_kernel::units::off_slot(hirsel_rt_kernel::units::HostCall::System, || {
                let mut active = ACTIVE
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if active.is_none() {
                    *active = Some(Relay::install()?);
                }
                #[expect(clippy::unwrap_used, reason = "the relay was installed just above")]
                let relay = active.as_mut().unwrap();
                relay.users += 1;
                io::Result::Ok(relay.state.clone())
            })?;
        Ok(Self {
            provider: Provider {
                state: Arc::as_ptr(&state).cast_mut().cast(),
                wait,
                issue: await_stop,
                resume: await_stop,
                abort,
                deliver,
            },
            release: |_| release(),
            scoped: false,
        })
    }

    pub(crate) fn provider(&self) -> *const Provider {
        &self.provider
    }
}
impl Drop for StopSignals {
    fn drop(&mut self) {
        // SAFETY: `release` runs once, for the provider it was built with.
        unsafe { (self.release)(&self.provider) };
    }
}

fn release() {
    // The last user joins the relay thread, off the slot.
    hirsel_rt_kernel::units::off_slot(hirsel_rt_kernel::units::HostCall::System, || {
        let mut active = ACTIVE
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        #[expect(
            clippy::unwrap_used,
            reason = "a releasing user holds the installed relay"
        )]
        let relay = active.as_mut().unwrap();
        relay.users -= 1;
        if relay.users == 0 {
            drop(active.take());
        }
    });
}

struct Relay {
    notice: Notice,
    thread: Option<JoinHandle<()>>,
    state: Arc<Mutex<State>>,
    previous: Vec<(i32, libc::sigaction)>,
    users: usize,
}
impl Relay {
    fn install() -> io::Result<Self> {
        // A blocking reader wakes on the first signal or shutdown. These are
        // the only two possible posts.
        let notice = Notice::new(false)?;
        let (reader, fd) = (notice.reader(), notice.writer());
        let state = Arc::new(Mutex::new(State::default()));
        let shared = state.clone();
        let thread = thread::Builder::new().spawn(move || relay(reader, &shared))?;
        let mut relay = Self {
            notice,
            thread: Some(thread),
            state,
            previous: Vec::with_capacity(SIGNALS.len()),
            users: 0,
        };
        SIGNAL_FD.store(fd, Ordering::Release);
        for signal in SIGNALS {
            // SAFETY: the actions have valid masks and a signal-safe handler.
            unsafe {
                let mut action: libc::sigaction = std::mem::zeroed();
                let mut previous: libc::sigaction = std::mem::zeroed();
                libc::sigemptyset(&mut action.sa_mask);
                action.sa_sigaction = handle as *const () as usize;
                action.sa_flags = libc::SA_RESTART;
                if libc::sigaction(signal, &action, &mut previous) < 0 {
                    return Err(io::Error::last_os_error());
                }
                relay.previous.push((signal, previous));
            }
        }
        Ok(relay)
    }
}
impl Drop for Relay {
    fn drop(&mut self) {
        for (signal, previous) in self.previous.drain(..) {
            // SAFETY: restore the action saved for this signal at installation.
            unsafe { libc::sigaction(signal, &previous, std::ptr::null_mut()) };
        }
        loop {
            let current = SIGNAL_FD.load(Ordering::Acquire);
            if current == NOTIFYING {
                std::hint::spin_loop();
            } else if SIGNAL_FD
                .compare_exchange(current, DISARMED, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
            {
                break;
            }
        }
        notify(self.notice.writer());
        if let Some(thread) = self.thread.take() {
            thread.joined();
        }
    }
}

/// Whether a Process stop relay owns `SIGINT` and `SIGTERM` in this process.
pub(crate) fn relayed() -> bool {
    SIGNAL_FD.load(Ordering::Acquire) != DISARMED
}

extern "C" fn handle(signal: i32) {
    loop {
        let fd = SIGNAL_FD.load(Ordering::Acquire);
        match fd {
            DISARMED => {
                // A handler already dispatched when shutdown restored the
                // embedding process's action. Hand delivery back to that action.
                unsafe { libc::raise(signal) };
                return;
            }
            NOTIFYING | RECEIVED => {
                // A secret read's terminal modes go back first.
                hirsel_rt_kernel::process::restore_input_now();
                // SAFETY: only async-signal-safe POSIX calls. Unblock this
                // signal on this thread and take its default crash action.
                unsafe {
                    libc::signal(signal, libc::SIG_DFL);
                    let mut mask = std::mem::zeroed();
                    libc::sigemptyset(&mut mask);
                    libc::sigaddset(&mut mask, signal);
                    libc::pthread_sigmask(libc::SIG_UNBLOCK, &mask, std::ptr::null_mut());
                    libc::raise(signal);
                    libc::_exit(128 + signal);
                }
            }
            _ => {
                if SIGNAL_FD
                    .compare_exchange(fd, NOTIFYING, Ordering::AcqRel, Ordering::Acquire)
                    .is_ok()
                {
                    notify(fd);
                    SIGNAL_FD.store(RECEIVED, Ordering::Release);
                    return;
                }
            }
        }
    }
}

fn notify(fd: i32) {
    // SAFETY: write is async-signal-safe. Restore the interrupted thread's
    // errno even if the write was interrupted by another signal.
    unsafe {
        let errno = sys::errno();
        let saved = *errno;
        while sys::post(fd) < 0 && *errno == libc::EINTR {}
        *errno = saved;
    }
}

fn relay(fd: i32, state: &Mutex<State>) {
    loop {
        // Installation owns the notice until this thread joins.
        if sys::take(fd) > 0 {
            break;
        }
        if io::Error::last_os_error().raw_os_error() != Some(libc::EINTR) {
            hirsel_rt_kernel::run_stop::record(hirsel_rt_kernel::run_stop::Stop::from_static(
                b"Signal",
            ));
            return;
        }
    }
    let tokens = {
        let mut state = state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.stopped = true;
        std::mem::take(&mut state.tokens)
    };
    for token in tokens {
        hirsel_rt_kernel::readiness::hirsel_core_ready(token);
    }
}

unsafe extern "C" fn wait(_: *mut u8, _: *mut Request, _: u64) -> Wait {
    Wait::default()
}

unsafe extern "C" fn await_stop(state: *mut u8, _: *mut Request, token: u64) -> Step {
    // SAFETY: the OS launch pins the relay through every Process operation.
    let mut state = unsafe { &*state.cast::<Mutex<State>>() }
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if state.stopped {
        Step::default()
    } else {
        state.tokens.insert(token);
        Step {
            kind: STEP_PENDING,
            ..Step::default()
        }
    }
}

unsafe extern "C" fn abort(state: *mut u8, _: *mut Request, token: u64, _: u8) -> Outcome {
    // SAFETY: the OS launch pins the relay through every Process operation.
    unsafe { &*state.cast::<Mutex<State>>() }
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .tokens
        .remove(&token);
    Outcome::CANCELLED
}
