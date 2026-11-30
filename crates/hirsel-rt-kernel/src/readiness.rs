//! Provider arrivals and stop notifications shared by all live waiters.
pub mod arms;
mod posted;
pub mod quiescence;
use quiescence::RunView;
use std::sync::{Arc, Mutex, atomic::Ordering};

/// Readiness tokens from `hirsel_core_ready`, which may run on any thread.
pub struct SchedulerWake {
    /// Only a scheduler observes posted tokens and port arrivals. A ledger
    /// bound directly to a pool Unit wakes its key without enqueuing a token.
    scheduler: bool,
    queue: Mutex<Option<Box<posted::ProviderQueue>>>,
    pending: crate::unit::atomics::AtomicBool,
    port: crate::unit::atomics::AtomicBool,
    unit: crate::unit::UnitKey,
    /// Host work this waiter depends on whose ready is still to come (a
    /// queued or running sync). It drops only after that ready is pushed, so
    /// a waiter that reads zero and then no pending ready is quiescent. The
    /// drop to zero notifies the waiter, which may have taken the ready and
    /// parked while the count was still one. Through the pool's seam, so the
    /// pool checker schedules that drop against the waiter's park.
    outside: crate::unit::atomics::AtomicUsize,
    /// A scheduler's run (tasks/quiet.rs), and whether it idles quiet.
    pub run: Option<Arc<RunView>>,
    pub quiet: quiescence::Quiet,
}
/// A scheduler handle pins the same port its Unit's publishers address.
#[derive(Clone)]
pub struct Readies(crate::unit::ledger::PortRef);

impl Readies {
    pub fn for_unit(unit: crate::unit::UnitKey) -> Self {
        Self::standalone(unit, None)
    }

    pub fn standalone(unit: crate::unit::UnitKey, run: Option<Arc<RunView>>) -> Self {
        Self(crate::unit::ledger::Port::with_scheduler(
            SchedulerWake::new(unit, run),
        ))
    }

    pub fn bind(
        port: crate::unit::ledger::PortRef,
        unit: crate::unit::UnitKey,
        run: Option<Arc<RunView>>,
    ) -> Self {
        port.install_scheduler(SchedulerWake::new(unit, run));
        Self(port)
    }

    pub fn make_language_unit(&self) -> crate::unit::ledger::UnitCtx {
        crate::unit::ledger::UnitCtx::on_port(self.0.clone())
    }
}

impl std::ops::Deref for Readies {
    type Target = SchedulerWake;

    fn deref(&self) -> &Self::Target {
        self.0.scheduler()
    }
}

impl SchedulerWake {
    fn new(unit: crate::unit::UnitKey, run: Option<Arc<RunView>>) -> Self {
        let mut wake = Self::direct(unit);
        wake.scheduler = true;
        wake.run = run;
        if unit == crate::unit::UnitKey::NONE {
            wake.queue = Mutex::new(Some(posted::ProviderQueue::for_thread()));
        }
        wake
    }

    pub(crate) fn direct(unit: crate::unit::UnitKey) -> Self {
        Self {
            scheduler: false,
            queue: Mutex::new(None),
            pending: crate::unit::atomics::AtomicBool::new(false),
            port: crate::unit::atomics::AtomicBool::new(false),
            outside: crate::unit::atomics::AtomicUsize::new(0),
            unit,
            run: None,
            quiet: quiescence::Quiet::default(),
        }
    }

    pub fn begin_outside(&self) {
        let count = self.outside.fetch_add(1, Ordering::SeqCst) + 1;
        self.reserve(count);
    }
    pub fn finish_outside(&self) {
        if self.outside.fetch_sub(1, Ordering::SeqCst) == 1 {
            self.notify();
        }
    }
    pub fn outside(&self) -> bool {
        self.outside.load(Ordering::SeqCst) != 0
    }
    pub fn unit_key(&self) -> crate::unit::UnitKey {
        self.unit
    }
    /// The port head carries its own arrivals. There is no operation token
    /// to enqueue or capture when the port readies the scheduler.
    pub fn ready_port(&self) {
        if self.scheduler {
            self.port.store(true, Ordering::Release);
            self.notify();
        } else {
            crate::unit::wake_key(self.unit);
        }
    }
    pub fn push(&self, token: u64) {
        self.enqueue(token);
        self.notify();
    }
    pub fn notify(&self) {
        self.wake_member();
        if self.unit == crate::unit::UnitKey::NONE {
            self.notify_thread();
        } else {
            crate::unit::wake_key(self.unit);
        }
    }

    pub fn set_thread_poller(&self, poller: Option<Arc<hirsel_core_net::Poller>>) {
        if self.unit == crate::unit::UnitKey::NONE {
            self.set_poller(poller);
        }
    }

    pub fn has_thread_poller(&self) -> bool {
        self.unit == crate::unit::UnitKey::NONE && self.has_poller()
    }
    #[cfg(feature = "unit-check")]
    pub fn has_outside(&self) -> bool {
        self.outside()
    }
    #[cfg(feature = "unit-check")]
    pub fn take_for_test(&self, token: u64) -> bool {
        self.take(token)
    }
}
/// Every live waiter: each run's scheduler, and a scheduler-less operation
/// while it waits. A token is unique in the process, so a ready reaches every
/// waiter and only the one holding that operation acts on it.
struct Registration {
    // Used only as an identity while the waiter is registered.
    execution: Option<usize>,
    waiter: Readies,
}
static WAITERS: Mutex<Vec<Registration>> = Mutex::new(Vec::new());
pub struct Registered(Readies);
impl Registered {
    pub fn waiter(&self) -> &Readies {
        &self.0
    }

    pub fn new(waiter: Readies) -> Self {
        register(&waiter);
        Self(waiter)
    }

    /// The helper ledger already pins the same inbox. It takes responsibility
    /// for removing the route on END or abandonment.
    pub fn hand_over(self, unit: &mut crate::unit::ledger::UnitCtx, member: quiescence::Member) {
        debug_assert!(std::ptr::eq(&*self.0.0, &*unit.port));
        if let Some(view) = &self.0.run {
            member.hand_over(view);
        }
        unit.owns_registration = true;
        let registered = std::mem::ManuallyDrop::new(self);
        // SAFETY: the suppressed destructor is the only other reader. This
        // releases the pin and leaves the route with the ledger.
        drop(unsafe { std::ptr::read(&registered.0) });
    }
}

impl crate::unit::ledger::UnitCtx {
    pub fn scheduler_waiter(&self) -> Readies {
        debug_assert!(self.owns_registration);
        Readies(self.port.clone())
    }

    /// The returning guard keeps the helper active through END publication.
    pub fn retire_scheduler(&mut self) -> Option<quiescence::Member> {
        if !std::mem::take(&mut self.owns_registration) {
            return None;
        }
        unregister_port(&self.port);
        let view = self.port.scheduler().run.clone();
        view.map(quiescence::Member::from_helper)
    }
}

impl Drop for Registered {
    fn drop(&mut self) {
        unregister(&self.0);
    }
}
pub fn register(waiter: &Readies) {
    WAITERS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push(Registration {
            execution: crate::run_stop::current_end().map(|end| std::ptr::from_ref(end).addr()),
            waiter: waiter.clone(),
        });
}
pub fn unregister(waiter: &Readies) {
    unregister_port(&waiter.0);
}

fn unregister_port(port: &crate::unit::ledger::Port) {
    WAITERS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .retain(|r| !std::ptr::eq(&*r.waiter.0, port));
}
impl SchedulerWake {
    /// After a ready is published: a quiet member is active again.
    #[inline]
    fn wake_member(&self) {
        if let Some(view) = &self.run {
            self.quiet.wake(view);
        }
    }
}

pub(crate) fn wake_execution(end: &crate::run_stop::RunEnd) {
    for_execution(end, |waiter| waiter.notify());
}

/// Post a Process stop token to schedulers of the Place that issued it.
pub fn ready_execution(end: &crate::run_stop::RunEnd, token: u64) {
    for_execution(end, |waiter| waiter.push(token));
}

fn for_execution(end: &crate::run_stop::RunEnd, visit: impl Fn(&Readies)) {
    let key = Some(std::ptr::from_ref(end).addr());
    let waiters = WAITERS.lock().unwrap_or_else(|e| e.into_inner());
    for registration in waiters.iter().filter(|r| r.execution == key) {
        visit(&registration.waiter);
    }
}

/// A provider readies the Park or Pending operation `token`. It may be called on
/// any thread, from inside a callback or a task: it only records the token, and
/// the operation's scheduler takes it at its next turn, after that turn's
/// cancellation requests and before any task is popped. Taken in W it calls `wait`; in I it calls `resume`. Readies of one
/// token in one turn are one wake. A token that is unknown, whose operation has
/// delivered, or whose operation is queued or running (between parks) is
/// dropped; a ready given while `issue` runs is taken after the operation parks
/// in I, so `resume` follows it. `resume` may answer Pending again.
#[unsafe(no_mangle)]
pub extern "C" fn hirsel_core_ready(token: u64) {
    for waiter in WAITERS.lock().unwrap_or_else(|e| e.into_inner()).iter() {
        waiter.waiter.push(token);
    }
}
