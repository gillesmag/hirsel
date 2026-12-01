//! Provider arrivals and stop notifications shared by all live waiters.
pub mod arms;
mod posted;
pub(crate) use posted::Extension;
pub mod quiescence;
use quiescence::RunView;
use std::sync::{Arc, Mutex, atomic::Ordering};

/// Readiness tokens from `hirsel_core_ready`, which may run on any thread.
pub struct SchedulerWake {
    /// Published last by the one installer. Only a scheduler observes posted
    /// tokens and port arrivals. A ledger bound directly to a pool Unit wakes
    /// its key without enqueuing a token.
    bound: std::sync::atomic::AtomicU8,
    pending: crate::unit::atomics::AtomicBool,
    port: crate::unit::atomics::AtomicBool,
    /// Whether a scheduler's run idles quiet (tasks/quiet.rs).
    pub quiet: quiescence::Quiet,
    /// The scheduling phase of the Unit behind this port, if any.
    pub(crate) phase: crate::unit::atomics::AtomicU8,
    /// Law 1: never two workers inside one Unit.
    pub(crate) inside: crate::unit::atomics::AtomicBool,
    /// The kind of dispatch its Unit's claim owner left (units_directory.rs).
    /// Only that owner reads or writes it, so it is not a checked atomic.
    pub(crate) dispatch: std::sync::atomic::AtomicU8,
    /// Null until a provider token, an outside job, a thread waiter or its
    /// Unit opens it. Replaced only under this port's Place lock (posted.rs).
    /// Its low bits name the kind of the allocation this wake's port begins.
    queue: std::sync::atomic::AtomicPtr<posted::Extension>,
    unit: std::sync::atomic::AtomicU64,
    /// One strong count of a scheduler's run, or null.
    run: std::sync::atomic::AtomicPtr<RunView>,
}
const UNBOUND: u8 = 0;
const BINDING: u8 = 1;
const DIRECT: u8 = 2;
const SCHEDULER: u8 = 3;
/// A scheduler handle pins the same port its Unit's publishers address.
#[derive(Clone)]
pub struct Readies(crate::unit::ledger::PortRef);

impl Readies {
    pub fn for_unit(unit: crate::unit::UnitKey) -> Self {
        Self::standalone(unit, None)
    }

    pub fn standalone(unit: crate::unit::UnitKey, run: Option<Arc<RunView>>) -> Self {
        Self(crate::unit::ledger::Port::with_scheduler(
            SchedulerWake::for_scheduler(unit, run),
        ))
    }

    pub fn bind(
        port: crate::unit::ledger::PortRef,
        unit: crate::unit::UnitKey,
        run: Option<Arc<RunView>>,
    ) -> Self {
        port.wake().bind(SCHEDULER, unit, run);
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
    /// A wake bound before its port is shared.
    fn for_scheduler(unit: crate::unit::UnitKey, run: Option<Arc<RunView>>) -> Self {
        let mut wake = Self::unbound();
        wake.bound = std::sync::atomic::AtomicU8::new(SCHEDULER);
        wake.unit = std::sync::atomic::AtomicU64::new(unit.0);
        let run = run.map_or(std::ptr::null(), Arc::into_raw);
        wake.run = std::sync::atomic::AtomicPtr::new(run.cast_mut());
        if unit == crate::unit::UnitKey::NONE {
            wake.queue =
                std::sync::atomic::AtomicPtr::new(Box::into_raw(posted::Extension::for_thread()));
        }
        wake
    }

    /// The allocation kind, fixed before the port is shared.
    pub(crate) fn of_kind(mut self, kind: usize) -> Self {
        debug_assert!(kind <= posted::KIND);
        let queue = self.queue.get_mut();
        *queue = queue.map_addr(|queue| queue | kind);
        self
    }

    pub(crate) fn kind(&self) -> usize {
        self.queue.load(Ordering::Relaxed).addr() & posted::KIND
    }

    pub(crate) fn unbound() -> Self {
        Self {
            bound: std::sync::atomic::AtomicU8::new(UNBOUND),
            pending: crate::unit::atomics::AtomicBool::new(false),
            port: crate::unit::atomics::AtomicBool::new(false),
            quiet: quiescence::Quiet::default(),
            phase: crate::unit::atomics::AtomicU8::new(0),
            inside: crate::unit::atomics::AtomicBool::new(false),
            dispatch: std::sync::atomic::AtomicU8::new(0),
            queue: std::sync::atomic::AtomicPtr::new(std::ptr::null_mut()),
            unit: std::sync::atomic::AtomicU64::new(crate::unit::UnitKey::NONE.0),
            run: std::sync::atomic::AtomicPtr::new(std::ptr::null_mut()),
        }
    }

    fn bind(&self, kind: u8, unit: crate::unit::UnitKey, run: Option<Arc<RunView>>) {
        let claimed =
            self.bound
                .compare_exchange(UNBOUND, BINDING, Ordering::Acquire, Ordering::Relaxed);
        assert!(claimed.is_ok());
        if kind == SCHEDULER && unit == crate::unit::UnitKey::NONE {
            self.lock().install(posted::Extension::for_thread());
        }
        self.unit.store(unit.0, Ordering::Relaxed);
        let published = self.run.load(Ordering::Relaxed);
        if published.is_null() {
            let run = run.map_or(std::ptr::null(), Arc::into_raw);
            self.run.store(run.cast_mut(), Ordering::Relaxed);
        } else {
            // A pooled record published its view with its key.
            debug_assert!(run.is_some_and(|run| std::ptr::eq(&*run, published)));
        }
        self.bound.store(kind, Ordering::Release);
    }

    /// The pool key of the allocation behind this port, written once before
    /// its directory entry makes the port reachable.
    pub(crate) fn publish_key(&self, unit: crate::unit::UnitKey) {
        let unpublished = self.unit.swap(unit.0, Ordering::Relaxed);
        debug_assert_eq!(unpublished, crate::unit::UnitKey::NONE.0);
    }

    /// The view a pooled record runs in, published with its key.
    pub(crate) fn publish_run(&self, run: Arc<RunView>) {
        let unpublished = self
            .run
            .swap(Arc::into_raw(run).cast_mut(), Ordering::Relaxed);
        debug_assert!(unpublished.is_null());
    }

    pub(crate) fn bind_direct(&self, unit: crate::unit::UnitKey) {
        self.bind(DIRECT, unit, None);
    }

    /// This wake once its receiver is bound.
    pub(crate) fn bound(&self) -> Option<&Self> {
        (self.bound.load(Ordering::Acquire) >= DIRECT).then_some(self)
    }

    /// A scheduler's run view.
    pub fn run_view(&self) -> Option<&RunView> {
        // SAFETY: the bound wake owns one strong count until it drops.
        unsafe { self.run.load(Ordering::Relaxed).as_ref() }
    }

    pub fn run(&self) -> Option<Arc<RunView>> {
        let view = self.run.load(Ordering::Relaxed);
        if view.is_null() {
            return None;
        }
        // SAFETY: as in run_view; the caller receives a count of its own.
        unsafe {
            Arc::increment_strong_count(view);
            Some(Arc::from_raw(view))
        }
    }

    pub fn unit_key(&self) -> crate::unit::UnitKey {
        crate::unit::UnitKey(self.unit.load(Ordering::Relaxed))
    }
    fn scheduler(&self) -> bool {
        self.bound.load(Ordering::Relaxed) == SCHEDULER
    }
    /// The port head carries its own arrivals. There is no operation token
    /// to enqueue or capture when the port readies the scheduler.
    pub fn ready_port(&self) {
        if self.scheduler() {
            self.port.store(true, Ordering::Release);
            self.notify();
        } else {
            crate::unit::wake_key(self.unit_key());
        }
    }
    pub fn push(&self, token: u64) {
        self.enqueue(token);
        self.notify();
    }
    pub fn notify(&self) {
        self.wake_member();
        let unit = self.unit_key();
        if unit == crate::unit::UnitKey::NONE {
            self.notify_thread();
        } else {
            crate::unit::wake_key(unit);
        }
    }

    pub fn set_thread_poller(&self, poller: Option<Arc<hirsel_core_net::Poller>>) {
        if self.unit_key() == crate::unit::UnitKey::NONE {
            self.set_poller(poller);
        }
    }

    pub fn has_thread_poller(&self) -> bool {
        self.unit_key() == crate::unit::UnitKey::NONE && self.has_poller()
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
        if let Some(view) = self.0.run_view() {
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
        let view = self.port.scheduler().run();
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

/// A port holds at most one registration: each register pairs with one
/// unregister. Its pin drops after the lock.
#[inline(never)]
fn unregister_port(port: &crate::unit::ledger::Port) {
    let mut waiters = WAITERS.lock().unwrap_or_else(|e| e.into_inner());
    let removed = waiters
        .iter()
        .position(|r| std::ptr::eq(&*r.waiter.0, port))
        .map(|index| waiters.swap_remove(index));
    debug_assert!(!waiters.iter().any(|r| std::ptr::eq(&*r.waiter.0, port)));
    drop(waiters);
    drop(removed);
}
impl SchedulerWake {
    /// After a ready is published: a quiet member is active again.
    #[inline]
    fn wake_member(&self) {
        if let Some(view) = self.run_view() {
            self.quiet.wake(view);
        }
    }
}

impl Drop for SchedulerWake {
    fn drop(&mut self) {
        let view = *self.run.get_mut();
        if !view.is_null() {
            // SAFETY: bind left this strong count with the wake.
            drop(unsafe { Arc::from_raw(view) });
        }
        self.drop_queue();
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
