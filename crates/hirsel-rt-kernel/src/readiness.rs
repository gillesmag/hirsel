//! Provider arrivals and stop notifications shared by all live waiters.
pub mod arms;
pub mod posted;
pub mod quiescence;
use quiescence::RunView;
use std::sync::{Arc, Mutex, atomic::Ordering};

/// Readiness tokens from `hirsel_core_ready`, which may run on any thread.
pub struct Readies {
    pub posted: posted::PostedReadiness,
    worker: std::thread::Thread,
    pub net: Mutex<Option<Arc<hirsel_core_net::Poller>>>,
    /// Host work this waiter depends on whose ready is still to come (a
    /// queued or running sync). It drops only after that ready is pushed, so
    /// a waiter that reads zero and then no pending ready is quiescent. The
    /// drop to zero notifies the waiter, which may have taken the ready and
    /// parked while the count was still one. Through the pool's seam, so the
    /// pool checker schedules that drop against the waiter's park.
    outside: crate::unit::atomics::AtomicUsize,
    /// mc-units-untied: the unit this waiter belongs to, or units::NONE.
    unit: crate::unit::UnitKey,
    /// A scheduler's run (tasks/quiet.rs), and whether it idles quiet.
    pub run: Option<Arc<RunView>>,
    pub quiet: quiescence::Quiet,
}
impl Readies {
    pub fn for_unit(unit: crate::unit::UnitKey) -> Arc<Self> {
        Arc::new(Self {
            posted: Default::default(),
            worker: std::thread::current(),
            net: Mutex::new(None),
            outside: crate::unit::atomics::AtomicUsize::new(0),
            unit,
            run: None,
            quiet: quiescence::Quiet::default(),
        })
    }
    pub fn begin_outside(&self) {
        let count = self.outside.fetch_add(1, Ordering::SeqCst) + 1;
        self.posted.reserve(count);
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
        self.posted.post_port();
        self.notify();
    }
    pub fn has_pending(&self) -> bool {
        self.posted.has_pending()
    }
    pub fn push(&self, token: u64) {
        self.posted.enqueue(token);
        self.notify();
    }
    pub fn notify(&self) {
        self.wake_member();
        if self.unit != crate::unit::UnitKey::NONE {
            crate::unit::wake_key(self.unit);
            return;
        }
        self.worker.unpark();
        self.wake_poller();
    }
    pub fn wake_poller(&self) {
        if let Some(net) = self.net.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
            net.wake();
        }
    }
    #[cfg(feature = "unit-check")]
    pub fn has_outside(&self) -> bool {
        self.outside()
    }
    #[cfg(feature = "unit-check")]
    pub fn take_for_test(&self, token: u64) -> bool {
        self.posted.take(token)
    }
}
/// Every live waiter: each run's scheduler, and a scheduler-less operation
/// while it waits. A token is unique in the process, so a ready reaches every
/// waiter and only the one holding that operation acts on it.
struct Registration {
    // Used only as an identity while the waiter is registered.
    execution: Option<usize>,
    waiter: Arc<Readies>,
}
static WAITERS: Mutex<Vec<Registration>> = Mutex::new(Vec::new());
pub struct Registered(Arc<Readies>);
impl Registered {
    pub fn new(waiter: Arc<Readies>) -> Self {
        register(&waiter);
        Self(waiter)
    }
}
impl Drop for Registered {
    fn drop(&mut self) {
        unregister(&self.0);
    }
}
pub fn register(waiter: &Arc<Readies>) {
    WAITERS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push(Registration {
            execution: crate::run_stop::current_end().map(|end| std::ptr::from_ref(end).addr()),
            waiter: waiter.clone(),
        });
}
pub fn unregister(waiter: &Arc<Readies>) {
    WAITERS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .retain(|r| !Arc::ptr_eq(&r.waiter, waiter));
}
impl Readies {
    /// A scheduler's waiter in `view`, whose activity its `Member` counts:
    /// the helper's, or one its root run holds.
    pub fn in_run(unit: crate::unit::UnitKey, view: Arc<RunView>) -> Arc<Self> {
        let mut readies = Self::for_unit(unit);
        Arc::get_mut(&mut readies).expect("new waiter").run = Some(view);
        readies
    }

    /// After a ready is published: a quiet member is active again.
    #[inline]
    fn wake_member(&self) {
        if let Some(view) = &self.run {
            self.quiet.wake(view);
        }
    }
}

pub(crate) fn wake_execution(end: &crate::run_stop::RunEnd) {
    for_execution(end, Readies::notify);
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
