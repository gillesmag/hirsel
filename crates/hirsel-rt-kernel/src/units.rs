//! The unit pool (CONC-15). A standalone executable that can reach
//! `task.spawn_unit` runs its root and helper units on a pool of `build.workers`
//! worker threads (or `max(1, C - P)` when omitted). A unit is one order of
//! events: its entry chain, scheduler, tasks, reactor and budget live
//! on its own stack and heap records. Units meet only through connections
//! (units_lang.rs over the ledger, units_ledger.rs). A socket can move as an
//! owned item over a connection.
//!
//! A unit recording: docs/recording.md, "Unit recordings". Each unit is its
//! own stream in the tape: its entry, its host frames, a TAKE frame for every
//! arrival it takes (at `take`, `take_single_item` and `release_take`), and
//! its unit operations. Sends and spawns are checked at issue, and whether one
//! is accepted is an input, so it is supplied from the stream. Each unit
//! replays from its own stream alone. Today (U2) each helper of a recorded run
//! has its own stream: its entry, host frames and END (tape/helper.rs). Takes,
//! unit operations and helper replay are not built.
#[path = "unit_memory.rs"]
pub mod memory;
#[cfg(feature = "testing")]
#[path = "units_observe.rs"]
pub(crate) mod observe;
use memory::UnitStack;
pub(crate) use memory::{Memory, SharedMemory};
#[path = "units_directory.rs"]
pub mod directory;
use directory::{UnitDirectory, create_unit};
pub use directory::{admit_root, spawn_job, spawn_language_job};
#[cfg(feature = "unit-check")]
#[path = "units_check.rs"]
pub mod check;
#[path = "units_hooks.rs"]
pub mod hooks;
#[path = "units_host.rs"]
pub mod host_calls;
use host_calls::Helpers;
pub use host_calls::{HostCall, off_slot, off_slot_charged};
#[path = "units_launch.rs"]
pub mod launch;
#[path = "units_ledger.rs"]
pub mod ledger;
use launch::worker_main;
pub use launch::{HostPool, launch, resolve_workers};
#[path = "units_plan.rs"]
pub mod plan;
pub use crate::unit::untied;
use hooks::{POOL, installed_pool};
pub use hooks::{Stock, install_pool, memory, pool, pool_hooks};
use plan::UntiedPlan;
#[path = "units_reply.rs"]
pub mod reply;
pub use reply::{Reply, file_poller, file_request, uses_file_ring};
#[path = "units_report.rs"]
pub mod report;
#[cfg(feature = "unit-check")]
use report::USTATS;
use report::{
    S_CREATE_NS, S_CREATED, S_GPOLL_BLOCKS, S_GPOLL_EVENTS, S_GPOLLS, S_LIFO, S_NOTIFIED_REQUEUE,
    S_OS_WAKES, S_PARKS, S_READY_TO_PARK_NS, S_RESUMES, S_STEALS, S_TIMER_FIRES, S_YIELDS,
    add_stat, bump, bump_host,
};
#[path = "units_timers.rs"]
pub mod timers;
use timers::{Deadlines, add_timer, clear_timer, fire_timers};
#[path = "units_sync.rs"]
pub(crate) mod sync;
use crate::unit::Mutex;
use crate::unit::atomics::AtomicU64;
pub use hirsel_rt_reactor::{ready::Ready, xstats_enabled};
use std::{
    cell::Cell,
    ptr,
    sync::{Arc, OnceLock, atomic::Ordering},
};

/// The running pool unit's id, or NONE outside the pool.
#[cfg(any(feature = "unit-check", feature = "testing"))]
#[inline(never)]
pub fn current() -> u32 {
    let u = if untied() {
        cur()
    } else {
        std::ptr::null_mut()
    };
    // SAFETY: a running unit's record is never freed.
    if u.is_null() {
        NONE
    } else {
        unsafe { (*u).id() }
    }
}

pub(crate) fn spin() -> bool {
    #[cfg(not(feature = "standalone"))]
    {
        false
    }
    #[cfg(feature = "standalone")]
    {
        static SPIN: OnceLock<bool> = OnceLock::new();
        *SPIN.get_or_init(|| std::env::var_os("HIRSEL_XSPIN").is_some())
    }
}

// ================================================================== untied
//
// The pool: runs the root unit, and every helper unit made later, on the
// configured or derived worker threads. A unit is one order of events: its run
// (scheduler, tasks, reactor, budget) lives in heap records, and a worker runs
// a turn of it on a stack from the pool's stock until it has nothing runnable
// or its slice ends. A helper whose tasks all gave their stacks back ends the
// turn and returns that stack (PACK-18); any other unit parks on it (switches
// back to the worker's host stack) or is requeued.
// At most one worker is inside a unit (checked on every entry). An idle
// worker steals a whole unit from another worker's queue.
//
// Wakes: a connection send posts to the receiver's port and makes it
// runnable (no syscall unless a worker must be woken). A sync helper's ready is routed to its issuing unit only. Socket
// readiness arrives through one pool poller that holds every unit's sockets
// (edge-triggered, tagged with the owning unit): an idle worker blocks in it,
// or a busy or searching worker polls it when no worker is blocked there.
// Each event joins the owning unit's arrival queue in the order it reached the
// unit, and the unit takes the queue at its next switch. Timers of parked
// units sit in one shared heap.
//
// Idle workers: a searcher watches the queued count for a few microseconds,
// then parks on its own handle. A wake hands one parked worker the searching
// role, so a burst of newly runnable units wakes one worker at a time.
use crate::unit::atomics::AtomicPtr;
use crate::unit::atomics::{AtomicBool, AtomicU32, AtomicUsize};
use std::cell::UnsafeCell;

use crate::unit::{NONE, UnitKey};
use directory::{Dispatch, OnceBox};
pub(crate) use directory::{Job, UnitPin};
const WAKE_TAG: u64 = u64::MAX;
const CONNECTION_SPINS: u64 = 16;
const SLICE_NS: u64 = 500_000;
const POLL_EVERY_NS: u64 = 100_000;

pub const PARKED: u8 = 0;
const QUEUED: u8 = 1;
const RUNNING: u8 = 2;
const NOTIFIED: u8 = 3;
const DONE: u8 = 4;

#[derive(Clone, Copy)]
enum After {
    Run,
    Wait(Option<u64>),
    /// Wait with the turn's stack given back: the next entry starts a turn.
    Vacate(Option<u64>),
    Yield,
    Done(u8),
}

/// Bound on the worker's host stack from claim until the Unit gives up its turn.
pub struct WorkerTurn {
    host: *mut *mut u8,
    saved_sp: *mut *mut u8,
    job: Cell<Option<Job>>,
    pub stackful: Cell<bool>,
    after: Cell<After>,
    slice_start: Cell<Option<u64>>,
}

crate::moved_tls! { static TURN: *const WorkerTurn = ptr::null(); }

/// Owned only by a Unit that opens a heap, waits outside a scheduler, changes
/// its diagnostic descriptor, or enables creation timing.
#[derive(Default)]
pub(crate) struct UnitLocal {
    heap: std::cell::OnceCell<Arc<crate::task_heap::Heap>>,
    charged_call: Cell<Option<host_calls::ActiveCall>>,
    alone: std::cell::OnceCell<crate::tasks::Alone>,
    stop_fd: Cell<Option<i32>>,
    created_ns: Cell<Option<u64>>,
}

#[derive(Default)]
pub struct SocketArrivals {
    pub queued: Vec<(u64, Ready)>,
    pub spare: Vec<(u64, Ready)>,
}

/// Installed when the Unit uses a deadline, socket, or worker-local resource.
/// Foreign producers use only the socket lock and deadline registration.
pub struct UnitExtensions {
    local: UnsafeCell<UnitLocal>,
    pub arrivals: Mutex<SocketArrivals>,
    pending: AtomicBool,
    timer_slot: AtomicU32,
    /// The park's position in that slot's deadline heap, under its lock.
    timer: UnsafeCell<crate::tasks::timers::Timer>,
    /// What a helper's run keeps between turns only while it has it.
    /// Only the Unit's claim owner touches it.
    pub(crate) spill: UnsafeCell<crate::tasks::root_run::RunSpill>,
    /// A helper root's deadline and child table, once it has either. Only
    /// the claim owner touches it.
    pub(crate) root: UnsafeCell<crate::tasks::RootRare>,
    /// A host body, suspended stack or test turns its dispatch left, whose
    /// kind is in the port's wake. Only the claim owner touches it.
    parked: std::sync::atomic::AtomicUsize,
}

impl Default for UnitExtensions {
    fn default() -> Self {
        Self {
            local: UnsafeCell::default(),
            arrivals: Mutex::new(SocketArrivals::default()),
            pending: AtomicBool::new(false),
            timer_slot: AtomicU32::new(NONE),
            timer: UnsafeCell::default(),
            spill: UnsafeCell::default(),
            root: UnsafeCell::default(),
            parked: std::sync::atomic::AtomicUsize::new(0),
        }
    }
}

pub struct Unit {
    #[cfg(feature = "testing")]
    observed_queue_ns: AtomicU64,
    #[cfg(feature = "testing")]
    observed_queue_cpu: AtomicU32,
    #[cfg(any(feature = "unit-check", feature = "charge-observation"))]
    pub(crate) observations: crate::peak::Stack,
    pub(super) sanitizer: hirsel_stack::sanitizer::FiberState,
}
// PACK-18: the plan charges every Unit this record, parked or not. Test,
// observation and sanitizer builds add their own fields to it.
#[cfg(not(any(
    feature = "unit-check",
    feature = "testing",
    feature = "charge-observation",
    feature = "sanitizer-asan",
    feature = "sanitizer-tsan"
)))]
const _: () = assert!(size_of::<Unit>() <= 160);
impl Unit {
    /// Only the current Unit may consult this binding. Every stackful return
    /// resolves it again, since a different worker may resume the Unit.
    pub fn active_turn(&self) -> &WorkerTurn {
        // SAFETY: run_unit pins the binding through its host-side switch.
        unsafe { &*TURN.get() }
    }
    /// The port ahead of this record names the occupant and holds its phase.
    fn wake(&self) -> &crate::readiness::SchedulerWake {
        // SAFETY: every Unit sits behind its port in one allocation.
        unsafe { UnitPin::port_of(self) }.wake()
    }
    fn state(&self) -> &crate::unit::atomics::AtomicU8 {
        &self.wake().phase
    }
    pub fn extensions(&self) -> &UnitExtensions {
        let wake = self.wake();
        let kept = wake.kept().unwrap_or_else(|| wake.keep());
        kept.unit().unwrap_or_else(|| kept.install_unit())
    }
    pub(crate) fn installed_extensions(&self) -> Option<&UnitExtensions> {
        self.wake().kept()?.unit()
    }
    /// The caller owns this Unit's current dispatch or its unpublished claim.
    pub(crate) unsafe fn local(&self) -> &UnitLocal {
        unsafe { &*self.extensions().local.get() }
    }

    fn note_park(&self) {
        if xstats_enabled() {
            add_stat(S_PARKS, 1);
            // SAFETY: the worker owns this Unit through its park.
            if let Some(created) = unsafe { self.local() }.created_ns.take() {
                add_stat(S_READY_TO_PARK_NS, now() - created);
            }
        }
    }

    // Only the worker running this Unit borrows its owner. A pool launch joins
    // its workers before dropping its executions, and retirement clears the slot.
    /// The execution this Unit runs for: its entry, its base configuration
    /// and the record a stop of it is written to (PACK-13). Every Unit on
    /// the port's view runs for the same one.
    #[expect(clippy::expect_used, reason = "a running Unit is published")]
    fn execution(&self) -> &crate::run_stop::Execution {
        // SAFETY: every Unit is the header record of its port allocation.
        let view = unsafe { UnitPin::port_of(self) }.run_view();
        let execution = view.expect("published Unit").execution();
        unsafe { &*ptr::with_exposed_provenance(execution) }
    }

    #[expect(clippy::expect_used, reason = "a running Unit is published")]
    fn view(&self) -> Arc<crate::readiness::quiescence::RunView> {
        // SAFETY: as in execution.
        unsafe { UnitPin::port_of(self) }
            .run()
            .expect("published Unit")
    }
}
pub fn one_turn(body: impl FnOnce() + Send + 'static) -> Job {
    Job::Host(Box::new(Box::new(body)))
}
// SAFETY: the Cells are touched only by the one worker inside the unit;
// entry and exit are ordered by the state word and the queue locks.
unsafe impl Sync for Unit {}
unsafe impl Send for Unit {}
impl crate::unit::ledger::PortHeader for Unit {
    const KIND: usize = 1;
    fn release(wake: &mut crate::readiness::SchedulerWake) {
        let Some(mut extensions) = wake.take_unit() else {
            return;
        };
        let owner = std::mem::take(extensions.parked.get_mut());
        if owner != 0 {
            // SAFETY: the last pin owns what the last dispatch left.
            drop(unsafe { directory::parked_owner(*wake.dispatch.get_mut(), owner) });
        }
    }
}

fn unit_ref(id: u32) -> Option<UnitPin> {
    installed_pool()?.units.get(id)
}

thread_local! {
    static WORKER_IX: Cell<usize> = const { Cell::new(usize::MAX) };
}
/// The unit running on this worker. Never inlined: a unit resumes on any
/// worker, so no caller may keep this thread's slot address across a park.
#[inline(always)]
pub(crate) fn cur() -> *mut Unit {
    crate::unit::current().cast()
}
#[inline(never)]
fn worker_ix() -> usize {
    WORKER_IX.get()
}
use crate::unit::work::{Queue, UnitPointer, WorkQueues};

pub struct Pool {
    pub w: usize,
    work: WorkQueues<Unit>,
    plan: UntiedPlan,
    pub units: UnitDirectory,
    pub helpers: Helpers,
    pub memory: Arc<Memory>,
    pollers: Arc<hirsel_rt_reactor::SlotPollers>,
    searching: AtomicUsize,
    /// Parked workers, most recent last, and their count for a lock-free check.
    idle: Mutex<Vec<usize>>,
    nsleep: AtomicUsize,
    /// Per worker: whether a wake handed it the search role.
    handed: Vec<AtomicBool>,
    /// Per worker slot: its poller, which only the slot's thread waits in.
    slots: Vec<Slot>,
    /// A socket registry has registered in the slot pollers.
    net_used: AtomicBool,
    pub stop: AtomicBool,
    spin_ns: u64,
}

/// One worker slot's poller and timers. The slot's thread owns both: it
/// alone waits in the poller and fires the timers, whether parked (blocked
/// in the poller until the earliest timer) or running units (checking the
/// poller and the timers at each unit switch). Other threads post to it a
/// wake, followed by a wake of the poller. A slot's thread never blocks in a
/// host call (`off_slot`), so it is the only thread that ever owns the slot.
///
/// Each slot owns its poller because an io_uring poll's readiness runs as
/// task work on the thread that armed it, and under `COOP_TASKRUN` that is
/// the only thread that sees it without an interrupt: a pool-wide ring
/// polled by whichever worker was free would leave readiness waiting on a
/// busy or parked arming thread. A worker parked in its own poller is woken
/// by its readiness, its timers and the pool's wakes alike.
struct Slot {
    poller: Arc<hirsel_rt_reactor::Poller>,
    /// The poller's readiness set, waited on directly when it is not an
    /// io_uring ring, and that set's wake.
    handle: hirsel_rt_reactor::ready::Handle,
    waker: Option<hirsel_rt_reactor::ready::Waker>,
    /// Live park deadlines on this slot as (deadline, unit id): at most one
    /// per unit.
    timers: Mutex<Deadlines>,
    /// The set's minimum, stored under its lock.
    next_timer: AtomicU64,
    /// epoll: when the slot's thread last polled without blocking.
    last_poll: AtomicU64,
}
impl Slot {
    fn new(poller: Arc<hirsel_rt_reactor::Poller>) -> Self {
        Slot {
            handle: poller.handle(),
            waker: poller.waker(),
            poller,
            timers: Mutex::new(Deadlines::default()),
            next_timer: AtomicU64::new(u64::MAX),
            last_poll: AtomicU64::new(0),
        }
    }
}
/// Units admitted and not yet ended. The initial units count from the
/// start; any later unit is admitted with `admit`. Reaching zero is the
/// decision to stop and is final: `admit` refuses from zero.
pub static LIVE: AtomicUsize = AtomicUsize::new(0);
pub fn now() -> u64 {
    sync::monotonic_ns()
}

/// Start a turn of `u` on a stock stack.
/// # Safety
/// `u` is dequeued by worker `ix` and no turn of it is on a stack.
unsafe fn start_turn(p: &Pool, ix: usize, u: &Unit) -> Result<UnitStack, crate::run_stop::Stop> {
    let stack = p.memory.take_turn_stack(ix)?;
    // SAFETY: by the contract; the stock stack is idle and this worker's.
    unsafe {
        *stack.saved_sp() = stack.prepare_frame(unit_entry, (u as *const Unit).cast_mut().cast());
        u.sanitizer.reset();
        Ok(stack)
    }
}

#[expect(clippy::unwrap_used, reason = "a launched Unit has its launch")]
pub(super) unsafe extern "C" fn unit_entry(a: *mut u8, _b: *mut u8) -> ! {
    // SAFETY: the directory pins the record through its terminal switch.
    unsafe {
        let u = &*(a as *const Unit);
        let _ = u.sanitizer.entered();
        let status = match u.active_turn().job.take() {
            Some(job) => {
                if let Some((job, deadline)) = job.turn() {
                    // The run holds nothing on this stack: the worker takes
                    // it back and the next entry calls the job again.
                    u.set_dispatch(Dispatch::Job(job));
                    u.note_park();
                    crate::tasks::check_idle_tls();
                    u.active_turn().after.set(After::Vacate(deadline));
                    u.sanitizer.switch_abandon(*u.active_turn().host)
                }
                0
            }
            None => (u.execution().launch.as_ref().unwrap().run)(),
        };
        // The program and all its local tasks have returned. A page with
        // outstanding slots still owns its Arc, even across record reuse.
        if let Some(heap) = u
            .installed_extensions()
            .and_then(|ext| (*ext.local.get()).heap.take())
        {
            heap.close();
        }
        u.active_turn().after.set(After::Done(status));
        u.sanitizer.switch_abandon(*u.active_turn().host)
    }
}

/// Switch from the running unit back to its worker until a worker resumes it.
fn leave(u: &Unit, after: After) {
    // SAFETY: on this unit's stack; `run_unit` moves the fiber guard on the host stack.
    unsafe {
        crate::tasks::check_idle_tls();
        u.active_turn().after.set(after);
        u.sanitizer
            .switch_out(u.active_turn().saved_sp, *u.active_turn().host);
    }
}

/// The running unit has nothing runnable: park until a wake or `deadline`.
pub fn park(deadline: Option<u64>) {
    (pool_hooks().park)(deadline);
}

fn park_unit(deadline: Option<u64>) {
    // SAFETY: called on the unit's own stack while it runs.
    let u = unsafe { &*cur() };
    u.note_park();
    // PACK-18: a Unit's first wait on its stack draws on a budget. Past it
    // the Unit's own execution stops by name; no other Unit is refused.
    if !u.active_turn().stackful.get() {
        let ended = u.execution().is_ended();
        if !pool().memory.admit_stackful(ended) {
            crate::run_stop::record(crate::run_stop::Stop::from_static(b"StackfulUnits"));
            return;
        }
        u.active_turn().stackful.set(true);
    }
    leave(u, After::Wait(deadline));
}

pub(crate) fn on_unit() -> bool {
    untied() && !cur().is_null()
}

/// Pin the current Unit through a lookup that can outlive its dispatch.
pub fn running() -> Option<UnitPin> {
    let key = crate::unit::current_key();
    (untied() && key != UnitKey::NONE)
        .then(|| unit_ref(key.slot()))
        .flatten()
}
/// Attach a root context to its running unit's heap.
pub(crate) fn heap_for_context() -> Option<Arc<crate::task_heap::Heap>> {
    on_unit().then(|| (pool_hooks().heap)())
}

pub(crate) fn with_alone<R>(visit: impl FnOnce(&crate::tasks::Alone) -> R) -> Option<R> {
    on_unit().then(|| {
        // SAFETY: the current dispatch pins its local storage. The callback
        // borrows the waiter only for this visit.
        visit(unsafe { &*(pool_hooks().alone)() })
    })
}

impl Unit {
    #[cfg(feature = "unit-check")]
    fn checked_status(&self) -> (&'static str, bool) {
        let phase = ["PARKED", "QUEUED", "RUNNING", "NOTIFIED", "DONE"]
            .get(self.state().raw() as usize)
            .copied()
            .unwrap_or("?");
        (
            phase,
            self.installed_extensions()
                .is_some_and(|ext| ext.pending.raw()),
        )
    }
    #[cfg(feature = "unit-check")]
    pub fn phase(&self) -> u8 {
        self.state().load(Ordering::Acquire)
    }

    pub fn id(&self) -> u32 {
        self.key().slot()
    }

    /// Assigned once, before the directory or a publisher can reach the record.
    fn key(&self) -> UnitKey {
        // SAFETY: every Unit is the header record of its port allocation.
        unsafe { UnitPin::port_of(self) }.key()
    }
}

fn work_waiting(p: &Pool, ix: usize) -> bool {
    p.work.queued(Ordering::Relaxed) != 0
        || p.work
            .private(ix)
            .is_some_and(|slot| !slot.load(Ordering::Relaxed).is_null())
}

/// Spin only while a peer can make progress on another worker. Check work
/// on every iteration, including the private slot that queued excludes.
pub(crate) fn spin_connection(key: UnitKey, mut ready: impl FnMut() -> bool) -> bool {
    let Some(p) = installed_pool() else {
        return false;
    };
    let Some(peer) = p.units.get(key.slot()) else {
        return false;
    };
    let running = || matches!(peer.state().load(Ordering::Relaxed), RUNNING | NOTIFIED);
    if p.w == 1 || peer.key() != key || !running() || ptr::eq(&*peer, cur()) {
        return false;
    }
    let ix = worker_ix();
    if ix >= p.w {
        return false;
    }
    for _ in 0..CONNECTION_SPINS {
        if work_waiting(&p, ix) || !running() {
            break;
        }
        if ready() {
            return true;
        }
        std::hint::spin_loop();
    }
    false
}

/// Requeue the running unit when another unit waits and its slice is over.
pub fn maybe_yield() {
    (pool_hooks().maybe_yield)();
}

fn yield_unit_if_needed() {
    let p = pool();
    let ix = worker_ix();
    let Some(private) = p.work.private(ix) else {
        requeue_detached();
        return;
    };
    if p.work.queued(Ordering::Relaxed) == 0 && private.load(Ordering::Relaxed).is_null() {
        return;
    }
    // SAFETY: called on the unit's own stack while it runs.
    let u = unsafe { &*cur() };
    // A turn that started without competition did not claim a timed slice.
    // If work has arrived since then, yield at this checkpoint.
    if u.active_turn()
        .slice_start
        .get()
        .is_some_and(|start| now().saturating_sub(start) < SLICE_NS)
    {
        return;
    }
    // A queued Unit holds its stack: past the budget it runs on instead.
    if !u.active_turn().stackful.get() {
        if !p.memory.admit_stackful(false) {
            // This sender cannot leave its stack. A private helper would be
            // inaccessible to another worker until the sender next parks.
            p.work.share_private(ix);
            notify_worker(&p, 0);
            return;
        }
        u.active_turn().stackful.set(true);
    }
    bump(S_YIELDS);
    leave(u, After::Yield);
}

#[cold]
fn requeue_detached() {
    if on_unit() {
        // SAFETY: this worker holds the Unit through the switch.
        let unit = unsafe { &*cur() };
        if !unit.active_turn().stackful.replace(true) {
            pool().memory.admit_stackful(true);
        }
        leave(unit, After::Yield);
    }
}

/// Publish readiness to the next entry. Only a parked unit needs a queue item.
fn mark_ready(u: &Unit) -> bool {
    u.state()
        .fetch_update(Ordering::AcqRel, Ordering::Acquire, |phase| match phase {
            PARKED => Some(QUEUED),
            RUNNING => Some(NOTIFIED),
            QUEUED | NOTIFIED => Some(phase),
            _ => None,
        })
        == Ok(PARKED)
}

// The caller holds the current occupant live, e.g. under timer or directory custody.
pub fn wake(u: &Unit) {
    if mark_ready(u) {
        enqueue(&pool(), u);
    }
}

fn wake_unit(key: UnitKey) {
    // A reused slot holds a later generation, which a stale key must not wake.
    if let Some(p) = installed_pool()
        && let Some(u) = p.units.get(key.slot())
        && u.key() == key
        && mark_ready(&u)
    {
        enqueue(&p, &u);
    }
}

#[cfg(feature = "unit-check")]
fn wake_id(id: u32) {
    wake_unit(UnitKey::new(id, 0));
}

/// The running unit and the slot its registrations go to, for the slot
/// pollers' tags: this thread's slot.
pub fn here() -> Option<hirsel_rt_reactor::Here> {
    let u = cur();
    if u.is_null() {
        return None;
    }
    // This callback runs before the registry can add a descriptor.
    pool().net_used.store(true, Ordering::Relaxed);
    Some(hirsel_rt_reactor::Here {
        // SAFETY: a live unit record.
        unit: unsafe { (*u).id() },
        slot: WORKER_IX.get(),
    })
}

fn enqueue(p: &Pool, u: &Unit) {
    #[cfg(feature = "testing")]
    observe::queued(u);
    let ix = worker_ix();
    let sender = cur();
    let on_turn = ix < p.w && !sender.is_null();
    if on_turn {
        // A local publication starts competition. Give the sender its normal
        // bounded slice so a following guest wait can park it in this turn.
        // SAFETY: only this worker executes the bound sender.
        let start = unsafe { &(*sender).active_turn().slice_start };
        if start.get().is_none() {
            start.set(Some(now()));
        }
    }
    p.work.enqueue(ix, on_turn, UnitPointer(u), || {
        if !on_turn {
            notify_worker(p, 0);
        }
    });
}

// ================================================================ off slot
//
// A slot's thread never blocks in a host call. A call that can wait without
// bound (a file or standard-stream operation, a spawn, a wait on the memory
// thread) runs on a host helper thread, or on the thread that owns the work,
// while its unit parks. The slot's thread runs other units meanwhile, and the
// unit resumes on whichever slot takes it after the call completes.

/// True when this thread is a slot thread running a pool unit, which can
/// park on a `Reply`.
pub fn in_unit() -> bool {
    !cur().is_null() && worker_ix() < pool().w
}

/// Wake a sleeping worker unless the workers already searching cover the
/// queued units. A handed worker counts as searching before the OS runs it,
/// so a burst wakes several workers at once instead of one wake at a time.
fn notify_worker(p: &Pool, reserved: usize) {
    let covered = |p: &Pool| {
        let s = p.searching.load(Ordering::SeqCst) + reserved;
        p.work.queued(Ordering::SeqCst) <= s
    };
    if covered(p) {
        return;
    }
    if p.nsleep.load(Ordering::SeqCst) > 0 {
        let idle = p
            .idle
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !covered(p) {
            hand_search(p, idle);
        }
    }
}

/// Wake the most recently parked worker, if any, with the search role.
fn hand_search(p: &Pool, mut idle: crate::unit::MutexGuard<'_, Vec<usize>>) -> bool {
    let Some(w) = idle.pop() else { return false };
    p.nsleep.fetch_sub(1, Ordering::SeqCst);
    // The woken worker searches on this count.
    p.searching.fetch_add(1, Ordering::SeqCst);
    p.handed[w].store(true, Ordering::Release);
    drop(idle);
    wake_slot(p, w);
    true
}

/// Wake slot `ix`'s thread out of its poller, or make its next wait return
/// at once: a MSG_RING completion on io_uring, the set's own wake otherwise.
pub fn wake_slot(p: &Pool, ix: usize) {
    bump(S_OS_WAKES);
    match p.slots[ix].waker {
        Some(waker) => sync::wake(waker),
        None => p.slots[ix].poller.wake(),
    }
}

#[path = "units_poll.rs"]
pub mod poll;
pub(crate) use hooks::{has_xready, take_xready};
use poll::{check_slot, park_slot};

fn find(p: &Pool, ix: usize) -> Option<UnitPointer<Unit>> {
    p.work.find(
        ix,
        || fire_timers(p, ix),
        || notify_worker(p, 0),
        |queue| match queue {
            Queue::Private => bump_host(S_LIFO),
            Queue::Stolen => bump_host(S_STEALS),
            _ => {}
        },
        #[cfg(feature = "testing")]
        observe::found,
    )
}

/// Socket registrations and armed timers can make units runnable at any
/// point in the turn. They keep the timed slice.
fn has_poll_sources(p: &Pool, ix: usize) -> bool {
    p.net_used.load(Ordering::Relaxed) || p.slots[ix].next_timer.load(Ordering::SeqCst) != u64::MAX
}

/// Run one queued unit until it parks, yields or ends.
unsafe fn run_unit(p: &Pool, ix: usize, up: UnitPointer<Unit>, host: &mut *mut u8) {
    // SAFETY: the dequeued record is live; this worker alone dequeued it.
    unsafe {
        let u = &*up.0;
        // We already claimed our next Unit. Wake a parked searcher for any
        // remaining stealable work before this guest can itself block.
        if p.work.queued(Ordering::Relaxed) != 0 {
            notify_worker(p, 0);
        }
        // A parked Unit can resume on another worker. Bind its stop domain on
        // this host stack for the turn, including any dispatch-time failure.
        let _execution = crate::run_stop::ExecutionScope::enter(u.execution());
        #[cfg(feature = "testing")]
        let entry_ns = if observe::enabled() { now() } else { 0 };

        // Acquire readiness published while this entry was already queued.
        let _prior = u.state().swap(RUNNING, Ordering::SeqCst);
        #[cfg(feature = "unit-check")]
        assert_eq!(_prior, QUEUED, "unit {} dequeued twice", u.id());
        // Law 1: never two workers inside one unit.
        if u.wake().inside.swap(true, Ordering::Acquire) {
            eprintln!("untied: law 1 violated: unit {} entered twice", u.id());
            std::process::abort();
        }
        let (stack, job, stackful) = match u.take_dispatch() {
            Dispatch::Suspended(stack) => (stack, None, true),
            dispatch => match start_turn(p, ix, u) {
                Ok(stack) => (stack, dispatch.into_job(), false),
                Err(stop) => {
                    crate::run_stop::record(stop);
                    drop(dispatch);
                    u.wake().inside.store(false, Ordering::Release);
                    drop(_execution);
                    retire(p, up);
                    return;
                }
            },
        };
        bump_host(S_RESUMES);
        #[cfg(feature = "testing")]
        if entry_ns != 0 {
            observe::enter(u, ix, entry_ns);
        }
        // Any park this entry ends is over: its deadline no longer applies.
        clear_timer(p, u);
        crate::unit::bind(up.0.cast_mut().cast(), u.key());
        // The worker's host stack does not move threads.
        let stop_fd = u
            .installed_extensions()
            .and_then(|ext| (*ext.local.get()).stop_fd.get())
            .unwrap_or(2);
        let prev_fd = crate::process::set_stop_fd_here(stop_fd);
        let timed = has_poll_sources(p, ix) || work_waiting(p, ix);
        let turn = WorkerTurn {
            host,
            saved_sp: stack.saved_sp(),
            job: Cell::new(job),
            stackful: Cell::new(stackful),
            after: Cell::new(After::Run),
            slice_start: Cell::new(timed.then(now)),
        };
        TURN.set_here(&raw const turn);
        (*stack.saved_fault()).restore();
        u.sanitizer
            .switch_in(turn.host, *stack.saved_sp(), stack.sanitizer_bounds());
        *stack.saved_fault() = crate::worker_fault::SuspendedFault::capture_and_clear();
        let used_fd = crate::process::set_stop_fd_here(prev_fd);
        if used_fd != stop_fd {
            u.local().stop_fd.set((used_fd != 2).then_some(used_fd));
        }
        let after = turn.after.get();
        let after = match after {
            After::Run if u.execution().is_ended() => After::Done(0),
            other => other,
        };
        if matches!(after, After::Done(_) | After::Vacate(_))
            && let Some(call) = u.take_charged_call()
        {
            call.abandon(p);
        }
        crate::unit::bind(std::ptr::null_mut(), UnitKey::NONE);
        TURN.set_here(ptr::null());
        u.execution().exit_on_foreign_stop();
        if matches!(after, After::Done(_) | After::Vacate(_)) {
            // The terminal switch of this turn returned to the host stack:
            // nothing can resume the turn's stack, so the stock has it back.
            u.sanitizer.clear();
            if turn.stackful.get() {
                p.memory.release_stackful();
            }
            p.memory.put_turn_stack(ix, stack);
        } else {
            debug_assert!(turn.stackful.get());
            if !stackful {
                p.memory.refill_spare(ix);
            }
            u.set_dispatch(Dispatch::Suspended(stack));
        }
        u.wake().inside.store(false, Ordering::Release);
        // The next worker may finish this execution as soon as we requeue it.
        drop(_execution);
        match after {
            After::Done(status) => {
                u.execution().worst.fetch_max(status, Ordering::Relaxed);
                if let Some(ext) = u.installed_extensions() {
                    // The last dispatch releases its local resources even if a
                    // foreign publisher still pins the retired inbox.
                    drop(std::mem::take(&mut *ext.local.get()));
                }
                retire(p, up);
            }
            After::Yield => {
                #[cfg(feature = "testing")]
                observe::queued(u);
                u.state().swap(QUEUED, Ordering::SeqCst);
                p.work.push(None, up);
            }
            After::Wait(deadline) | After::Vacate(deadline) => {
                if let Some(at) = deadline {
                    add_timer(p, ix, at, u);
                }
                if u.state()
                    .compare_exchange(RUNNING, PARKED, Ordering::AcqRel, Ordering::Acquire)
                    .is_err()
                {
                    // Woken while it ran: run it again.
                    bump_host(S_NOTIFIED_REQUEUE);
                    #[cfg(feature = "testing")]
                    observe::queued(u);
                    u.state().swap(QUEUED, Ordering::SeqCst);
                    p.work.push(Some(ix), up);
                }
            }
            After::Run => crate::run_stop::stop_static(b"UnitLeftWithoutReason"),
        }
        // Between units the slot's own thread takes its readiness and fires
        // its timers: nobody else waits in its poller.
        check_slot(p, ix);
    }
}

unsafe fn retire(p: &Pool, up: UnitPointer<Unit>) {
    unsafe { &*up.0 }.state().store(DONE, Ordering::SeqCst);
    if p.units.retire(up) {
        host_calls::stop_pool(p);
    }
}

fn pool_done(p: &Pool) -> bool {
    crate::run_stop::is_ended()
        || (p.stop.load(Ordering::SeqCst) && p.work.queued(Ordering::SeqCst) == 0)
}

/// Run slot `ix` on this thread until the pool stops.
fn run_slot(p: &Pool, ix: usize) {
    WORKER_IX.set(ix);
    let mut host: *mut u8 = std::ptr::null_mut();
    // A wake handed this worker the search role (already counted).
    let mut handed = false;
    loop {
        if !crate::run_stop::is_ended()
            && !handed
            && let Some(u) = find(p, ix)
        {
            // SAFETY: a dequeued unit.
            unsafe { run_unit(p, ix, u, &mut host) };
            continue;
        }
        if pool_done(p) {
            if handed {
                p.searching.fetch_sub(1, Ordering::SeqCst);
            }
            break;
        }
        // Search: at most half the workers at once. A searcher watches the
        // queued count without taking queue locks, and checks its own slot.
        let mut got = None;
        if std::mem::take(&mut handed) || 2 * p.searching.fetch_add(1, Ordering::SeqCst) < p.w {
            let t0 = now();
            let mut i = 0u32;
            loop {
                if p.work.queued(Ordering::SeqCst) > 0
                    && let Some(u) = find(p, ix)
                {
                    got = Some(u);
                    break;
                }
                i = i.wrapping_add(1);
                if i % 64 == 0 {
                    if now() - t0 > p.spin_ns
                        || p.stop.load(Ordering::Relaxed)
                        || crate::run_stop::is_ended()
                    {
                        break;
                    }
                    check_slot(p, ix);
                }
                std::hint::spin_loop();
            }
        }
        p.searching.fetch_sub(1, Ordering::SeqCst);
        if let Some(u) = got {
            // SAFETY: a dequeued unit.
            unsafe { run_unit(p, ix, u, &mut host) };
            continue;
        }
        if pool_done(p) {
            break;
        }
        crate::code::worker_park();
        handed = park_slot(p, ix);
    }
}
