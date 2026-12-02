//! The Linux readiness provider: [`crate::ready`]'s events are epoll events,
//! and the epoll backend of a [`Poller`]. Each watched descriptor has one
//! edge-triggered interest; a poller's wake is an eventfd it watches
//! edge-triggered and never reads.
use super::{
    Backend, PollEvents, PollOperations, Poller, ReadinessBatch, TIMER, Turn, WAKE, checked,
};
use crate::ready::{Event, Trigger};
use std::{
    io,
    mem::ManuallyDrop,
    os::fd::{AsRawFd, BorrowedFd, FromRawFd, OwnedFd, RawFd},
    sync::{Arc, Mutex, OnceLock},
};

pub(crate) type RawEvent = libc::epoll_event;
/// A readiness handle carries the epoll descriptor and its per-poller timerfd
/// (`-1` for a stateless `Selector`).
pub(crate) type HandleId = (RawFd, RawFd);
/// A wake is an eventfd: woken by an eight-byte add, reported by its set.
pub(crate) type WakerId = RawFd;
pub(crate) type WakeSource = OwnedFd;
/// The child a selector watches for exit: its pidfd.
pub type Child<'a> = BorrowedFd<'a>;

pub(crate) fn selector_handle(fd: RawFd) -> HandleId {
    (fd, -1)
}
pub(crate) fn handle_fd(handle: HandleId) -> RawFd {
    handle.0
}
pub(crate) fn waker_id(source: &WakeSource) -> WakerId {
    source.as_raw_fd()
}

pub(crate) const READABLE: u32 = libc::EPOLLIN as u32;
pub(crate) const WRITABLE: u32 = libc::EPOLLOUT as u32;
pub(crate) const READ_CLOSED: u32 = libc::EPOLLRDHUP as u32;
pub(crate) const HANG_UP: u32 = libc::EPOLLHUP as u32;
pub(crate) const ERROR: u32 = libc::EPOLLERR as u32;
pub(crate) const CHANGED: u32 = libc::EPOLLPRI as u32;
/// A socket's persistent interest: every direction and the peer's shutdown.
pub(super) const INTEREST: u32 = READABLE | WRITABLE | READ_CLOSED;

pub(crate) const fn raw_event(token: u64, ready: u32) -> RawEvent {
    libc::epoll_event {
        events: ready,
        u64: token,
    }
}
#[inline(always)]
pub(crate) fn token(event: &RawEvent) -> u64 {
    event.u64
}
#[inline(always)]
pub(crate) fn ready(event: &RawEvent) -> u32 {
    event.events
}

/// io_uring reports a poll's result as a poll(2) mask, whose bits are
/// epoll's on Linux.
impl crate::ready::Ready {
    pub(super) const fn from_poll_mask(mask: u32) -> Self {
        Self(mask)
    }
    pub(super) const fn poll_mask(self) -> u32 {
        self.0
    }
}

const ZERO_TIMESPEC: libc::timespec = libc::timespec {
    tv_sec: 0,
    tv_nsec: 0,
};

const DISARM_TIMER: libc::itimerspec = libc::itimerspec {
    it_interval: ZERO_TIMESPEC,
    it_value: ZERO_TIMESPEC,
};

fn timespec(timeout_ns: u64) -> libc::timespec {
    // Kernel ktime_t is signed 64-bit nanoseconds (~292 years).
    let clamped = timeout_ns.min(i64::MAX as u64);
    libc::timespec {
        tv_sec: (clamped / 1_000_000_000) as libc::time_t,
        tv_nsec: (clamped % 1_000_000_000) as libc::c_long,
    }
}

fn timerfd() -> io::Result<OwnedFd> {
    // SAFETY: creates a new, uniquely owned CLOEXEC nonblocking monotonic timerfd.
    Ok(unsafe {
        OwnedFd::from_raw_fd(checked(libc::timerfd_create(
            libc::CLOCK_MONOTONIC,
            libc::TFD_CLOEXEC | libc::TFD_NONBLOCK,
        ))?)
    })
}

fn set_timer(fd: RawFd, timeout_ns: Option<u64>) -> io::Result<()> {
    let spec = match timeout_ns {
        Some(ns) => libc::itimerspec {
            it_interval: ZERO_TIMESPEC,
            it_value: timespec(ns.max(1)),
        },
        None => DISARM_TIMER,
    };
    // SAFETY: live timerfd and initialized itimerspec.
    checked(unsafe { libc::timerfd_settime(fd, 0, &spec, std::ptr::null_mut()) })?;
    Ok(())
}

fn drain_timer(fd: RawFd) {
    let mut expirations = 0u64;
    // SAFETY: nonblocking timerfd reads an eight-byte expiration counter.
    unsafe { libc::read(fd, (&raw mut expirations).cast(), 8) };
}

fn wait_pwait2(epoll: RawFd, events: &mut [Event], max: i32, timeout_ns: u64) -> io::Result<usize> {
    let ts = timespec(timeout_ns);
    // SAFETY: Event is a transparent epoll_event, and the timespec lives through the syscall.
    let count = unsafe {
        libc::syscall(
            libc::SYS_epoll_pwait2,
            epoll,
            events.as_mut_ptr().cast::<libc::epoll_event>(),
            max,
            &raw const ts,
            std::ptr::null::<libc::sigset_t>(),
            0usize,
        ) as i32
    };
    Ok(checked(count)? as usize)
}

#[inline(always)]
pub(crate) fn wait(
    (epoll, timer): HandleId,
    events: &mut [Event],
    timeout_ns: Option<u64>,
) -> io::Result<usize> {
    let max = i32::try_from(events.len()).unwrap_or(i32::MAX);
    match timeout_ns {
        None => {
            // SAFETY: Event is a transparent epoll_event, and epoll writes at most `max` of them.
            let count = unsafe { libc::epoll_wait(epoll, events.as_mut_ptr().cast(), max, -1) };
            Ok(checked(count)? as usize)
        }
        Some(0) => {
            // SAFETY: Event is a transparent epoll_event, and epoll writes at most `max` of them.
            let count = unsafe { libc::epoll_wait(epoll, events.as_mut_ptr().cast(), max, 0) };
            Ok(checked(count)? as usize)
        }
        Some(ns) if timer >= 0 && max > 0 => {
            // Arm the per-poller one-shot monotonic timerfd (zero kernel slack)
            // rather than epoll_pwait2's select_estimate_accuracy slack.
            set_timer(timer, Some(ns))?;
            // SAFETY: Event is a transparent epoll_event, and epoll writes at most `max` of them.
            let count = unsafe { libc::epoll_wait(epoll, events.as_mut_ptr().cast(), max, -1) };
            if count < 0 {
                let err = io::Error::last_os_error();
                let _ = set_timer(timer, None);
                return Err(err);
            }
            let len = count as usize;
            let mut kept = 0usize;
            let mut fired = false;
            for i in 0..len {
                if events[i].token() == TIMER {
                    fired = true;
                } else {
                    if kept != i {
                        events[kept] = events[i];
                    }
                    kept += 1;
                }
            }
            if fired {
                drain_timer(timer);
            } else {
                // Disarming resets kernel ticks to zero so no late expiration can
                // wake a subsequent idle wait that has no pending deadline.
                let _ = set_timer(timer, None);
            }
            Ok(kept)
        }
        Some(ns) => wait_pwait2(epoll, events, max, ns),
    }
}

/// Write one to an eventfd counter, retrying an interrupted write.
pub(crate) fn wake(eventfd: RawFd) {
    let one = 1u64;
    loop {
        // SAFETY: a nonblocking eventfd takes an eight-byte counter add;
        // EAGAIN means a wake is already pending in the saturated counter.
        if unsafe { libc::write(eventfd, (&raw const one).cast(), 8) } >= 0
            || io::Error::last_os_error().raw_os_error() != Some(libc::EINTR)
        {
            return;
        }
    }
}

/// Take an eventfd's pending count.
pub(crate) fn reset(eventfd: &WakeSource) {
    let mut pending = 0u64;
    // SAFETY: a nonblocking eventfd reads exactly one u64.
    unsafe { libc::read(eventfd.as_raw_fd(), (&raw mut pending).cast(), 8) };
}

pub(super) fn eventfd() -> io::Result<OwnedFd> {
    // SAFETY: creates a new, uniquely owned CLOEXEC descriptor.
    Ok(unsafe {
        OwnedFd::from_raw_fd(checked(libc::eventfd(
            0,
            libc::EFD_CLOEXEC | libc::EFD_NONBLOCK,
        ))?)
    })
}

pub(crate) fn selector() -> io::Result<OwnedFd> {
    // SAFETY: creates a new, uniquely owned CLOEXEC descriptor.
    Ok(unsafe { OwnedFd::from_raw_fd(checked(libc::epoll_create1(libc::EPOLL_CLOEXEC))?) })
}

fn ctl(epoll: RawFd, op: i32, fd: RawFd, flags: u32, token: u64) -> io::Result<()> {
    let mut event = raw_event(token, flags);
    // SAFETY: live descriptors and an initialized event; DEL ignores it.
    checked(unsafe { libc::epoll_ctl(epoll, op, fd, &mut event) })?;
    Ok(())
}

pub(crate) fn add(
    epoll: RawFd,
    fd: RawFd,
    token: u64,
    interest: u32,
    trigger: Trigger,
) -> io::Result<()> {
    let once = match trigger {
        Trigger::Level => 0,
        Trigger::Once => libc::EPOLLONESHOT as u32,
    };
    ctl(epoll, libc::EPOLL_CTL_ADD, fd, interest | once, token)
}

pub(crate) fn modify(epoll: RawFd, fd: RawFd, token: u64, interest: u32) -> io::Result<()> {
    ctl(epoll, libc::EPOLL_CTL_MOD, fd, interest, token)
}

pub(crate) fn remove(epoll: RawFd, fd: RawFd) -> io::Result<()> {
    ctl(epoll, libc::EPOLL_CTL_DEL, fd, 0, 0)
}

/// A pidfd turns readable once its process exits.
pub(crate) fn add_exit(epoll: RawFd, pidfd: BorrowedFd<'_>, token: u64) -> io::Result<()> {
    add(epoll, pidfd.as_raw_fd(), token, READABLE, Trigger::Once)
}

/// A level-triggered eventfd watched under `token`.
pub(crate) fn wake_source(epoll: RawFd, token: u64) -> io::Result<OwnedFd> {
    let fd = eventfd()?;
    add(epoll, fd.as_raw_fd(), token, READABLE, Trigger::Level)?;
    Ok(fd)
}

impl Poller {
    pub(super) fn new_readiness_with(plan: super::ReactorPlan) -> io::Result<Arc<Self>> {
        let turn_plan = plan.turn;
        let batch = ReadinessBatch::of(plan);
        let poller = Arc::new(Self {
            backend: Backend::Epoll {
                epoll: selector()?,
                wake: eventfd()?,
                timer: timerfd()?,
                sends: ManuallyDrop::new(Mutex::default()),
                batch,
            },
            udp_groups: ManuallyDrop::new(OnceLock::new()),
            udp_budget: Mutex::new(crate::udp::TurnBudget::new(
                turn_plan.udp_batch,
                turn_plan.udp_bytes,
            )),
            turn_plan,
            udp_deferred: ManuallyDrop::new(Mutex::new(super::udp_group::Deferred::new(turn_plan))),
            events: Mutex::new(Vec::with_capacity(batch.capacity)),
            operations: &PollOperations {
                poll_registry: super::Sockets::poll_registry,
                poll: Self::poll_epoll,
                wake: Self::wake_eventfd,
                add: Self::add_epoll,
                remove: Self::remove_epoll,
                release: Self::release_readiness,
            },
        });
        poller.epoll_ctl(
            libc::EPOLL_CTL_ADD,
            poller.wake_fd(),
            READABLE | libc::EPOLLET as u32,
            WAKE,
        )?;
        poller.epoll_ctl(
            libc::EPOLL_CTL_ADD,
            poller.timer_fd(),
            READABLE | libc::EPOLLET as u32,
            TIMER,
        )?;
        Ok(poller)
    }

    fn epoll_ctl(&self, op: i32, fd: i32, flags: u32, token: u64) -> io::Result<()> {
        let Backend::Epoll { epoll, .. } = &self.backend else {
            unreachable!()
        };
        ctl(epoll.as_raw_fd(), op, fd, flags, token)
    }

    fn add_epoll(&self, fd: &Arc<OwnedFd>, tag: u64, _owner: bool) -> io::Result<()> {
        self.epoll_ctl(
            libc::EPOLL_CTL_ADD,
            fd.as_raw_fd(),
            INTEREST | libc::EPOLLET as u32,
            tag,
        )
    }

    fn remove_epoll(&self, fd: i32, _tag: u64, _closing: bool, _owner: bool) -> io::Result<()> {
        self.epoll_ctl(libc::EPOLL_CTL_DEL, fd, 0, 0)
    }

    // The optional operations are installed with the native poller, so a
    // scheduler that can never construct one does not link this syscall path.
    fn poll_epoll<'a>(
        &'a self,
        mut events: Turn<'a>,
        timeout_ns: Option<u64>,
    ) -> io::Result<Option<PollEvents<'a>>> {
        let Backend::Epoll {
            epoll,
            timer,
            batch,
            ..
        } = &self.backend
        else {
            unreachable!()
        };
        let timeout_ns = if self.readiness_sends_due() {
            Some(0)
        } else {
            timeout_ns
        };
        events.resize(batch.capacity, Event::EMPTY);
        crate::note_poll_wait();
        let len = match wait(
            (epoll.as_raw_fd(), timer.as_raw_fd()),
            &mut events[..batch.completions],
            timeout_ns,
        ) {
            Ok(len) => len,
            Err(err) if err.raw_os_error() == Some(libc::EINTR) => return Ok(None),
            Err(err) => return Err(err),
        };
        let visible = self.finish_readiness_turn(&mut events, len);
        Ok(Some(PollEvents(events, visible)))
    }

    /// The wake eventfd, registered edge-triggered under `WAKE`.
    pub(super) fn wake_fd(&self) -> i32 {
        match &self.backend {
            Backend::Epoll { wake, .. } => wake.as_raw_fd(),
            Backend::Uring(_) => unreachable!("a ring is woken by MSG_RING"),
        }
    }

    /// The deadline timerfd, registered edge-triggered under `TIMER`.
    fn timer_fd(&self) -> i32 {
        match &self.backend {
            Backend::Epoll { timer, .. } => timer.as_raw_fd(),
            Backend::Uring(_) => unreachable!("a ring times out via EXT_ARG"),
        }
    }

    fn wake_eventfd(&self) {
        wake(self.wake_fd());
    }
}
