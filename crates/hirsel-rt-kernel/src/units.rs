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
pub use directory::{
    admit_root, spawn_job, spawn_job_on_dedicated, spawn_language_job,
    spawn_language_job_on_dedicated,
};
#[cfg(feature = "unit-check")]
#[path = "units_check.rs"]
pub mod check;
#[path = "units_hooks.rs"]
pub mod hooks;
#[path = "units_host.rs"]
pub mod host_calls;
use host_calls::Helpers;
pub use host_calls::{HostCall, off_slot, off_slot_charged};
#[path = "units_dedicated.rs"]
pub(super) mod dedicated;
#[cfg(feature = "unit-check")]
use dedicated::dedicated_worker_main_check;
pub(crate) use dedicated::on_dedicated_slot;
use dedicated::{DedicatedTable, push_unit};
pub use dedicated::{
    acquire_dedicated_shard, dedicated_shard_count, dedicated_slot_of,
    launch_planned_with_dedicated, launch_with_dedicated, release_dedicated_shard,
    resolve_worker_layout, resolve_worker_layout_with,
};
#[path = "units_launch.rs"]
pub mod launch;
#[path = "units_ledger.rs"]
pub mod ledger;
#[cfg(feature = "unit-check")]
use launch::worker_main;
pub use launch::{
    HELPER_DEFAULT_MAX_WORKERS, HostPool, UNTIED_WORKERS_ENV, capped_default_workers,
    env_untied_workers, launch, parse_untied_workers, resolve_workers, resolve_workers_with,
};
#[path = "units_plan.rs"]
pub mod plan;
pub use crate::unit::untied;
use hooks::{POOL, installed_pool, with_installed_pool, with_pool};
pub use hooks::{PoolHooks, Stock, install_pool, memory, pool, pool_hooks};
#[cfg(feature = "sim-world")]
pub use hooks::{SimPoolHooks, SimPoolHooksGuard, install_sim_pool_hooks};
pub use plan::{
    CorePlan, DEFAULT_DEDICATED_SPIN_US, DedicatedConfig, UntiedPlan, WorkerLayout,
    select_core_plan, select_core_plan_with,
};
#[path = "units_reply.rs"]
pub mod reply;
pub use reply::{Reply, file_poller, file_request, uses_file_ring};
#[path = "units_report.rs"]
pub mod report;
#[cfg(feature = "sim-world")]
#[path = "units_sim.rs"]
pub mod sim;
#[cfg(feature = "unit-check")]
use report::USTATS;
use report::{
    S_CREATE_NS, S_CREATED, S_GPOLL_BLOCKS, S_GPOLL_EVENTS, S_GPOLLS, S_LIFO, S_NOTIFIED_REQUEUE,
    S_OS_WAKES, S_PARKS, S_READY_TO_PARK_NS, S_RESUMES, S_STEALS, S_TIMER_FIRES, S_YIELDS,
    add_stat, bump, bump_host,
};
#[path = "units_timers.rs"]
pub mod timers;
use timers::{Deadlines, add_timer, clear_timer, fire_timers, fire_timers_at};
#[path = "units_sync.rs"]
pub(crate) mod sync;
use crate::unit::Mutex;
use crate::unit::atomics::{AtomicBool, AtomicPtr, AtomicU32, AtomicU64, AtomicUsize};
pub use hirsel_rt_reactor::{ready::Ready, xstats_enabled};
use std::{
    cell::{Cell, UnsafeCell},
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
// Private slot: a unit woken on its sender's turn goes to the sender's
// worker, without a wake, and runs when the sender switches, keeping the
// locality of a send followed by a wait. A sender that is still running
// LIFO_GRACE_NS later shares that unit at its next checkpoint, when a worker
// is idle or searching, and wakes it, so a woken unit never waits behind a
// whole slice while a worker is free (Go steals a running P's runnext only
// from an idle P). With every worker busy it stays in the slot.
//
// Idle workers: at most one idle worker stays in `idle_search` watching the
// queued count for a few microseconds before parking on its own handle; other
// idle workers park immediately. A wake routes first to the woken unit's last
// worker when that worker is parked or searching, otherwise to any idle worker
// with the searching role.
use crate::unit::{NONE, UnitKey};
use directory::{Dispatch, OnceBox};
pub(crate) use directory::{Job, UnitPin};
const WAKE_TAG: u64 = u64::MAX;
const CONNECTION_SPINS: u64 = 16;
const SLICE_NS: u64 = 500_000;
/// How long a unit woken into its sender's private slot waits for the sender
/// to switch before the sender shares it with a searcher: Go's back-off
/// before stealing a running P's runnext.
const LIFO_GRACE_NS: u64 = 3_000;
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
        unsafe { &*crate::worker_tls::turn().cast() }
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
    with_installed_pool(|p| p.units.get(id)).flatten()
}

/// The unit running on this worker. Never inlined: a unit resumes on any
/// worker, so no caller may keep this thread's slot address across a park.
#[inline(always)]
pub(crate) fn cur() -> *mut Unit {
    crate::unit::current().cast()
}
#[inline(always)]
fn worker_ix() -> usize {
    crate::worker_tls::worker_ix()
}
use crate::returns::CachePadded;
use crate::unit::work::{Queue, UnitPointer, WorkQueues};

pub struct Pool {
    pub w: usize,
    work: WorkQueues<Unit>,
    pub(super) dedicated: DedicatedTable,
    plan: UntiedPlan,
    pub units: UnitDirectory,
    pub helpers: Helpers,
    pub memory: Arc<Memory>,
    pollers: Arc<hirsel_rt_reactor::SlotPollers>,
    searching: CachePadded<AtomicUsize>,
    /// Parked workers, most recent last, and their count for a lock-free check.
    idle: Mutex<Vec<usize>>,
    nsleep: CachePadded<AtomicUsize>,
    /// Per worker slot (`0..w + D`): whether a wake handed it the search role.
    handed: Vec<AtomicBool>,
    /// Lazy worker lifecycle and live worker count (`1..=w`).
    pub(super) workers: launch::WorkerSpawner,
    /// Per worker slot (`0..w + D`): its poller, which only the slot's thread waits in.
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
    io: OnceLock<launch::SlotIo>,
    /// Live park deadlines on this slot as (deadline, unit id): at most one
    /// per unit.
    timers: Mutex<Deadlines>,
    /// The set's minimum, stored under its lock.
    next_timer: AtomicU64,
    /// epoll: when the slot's thread last polled without blocking.
    last_poll: AtomicU64,
}
/// Units admitted and not yet ended. The initial units count from the
/// start; any later unit is admitted with `admit`. Reaching zero is the
/// decision to stop and is final: `admit` refuses from zero.
pub static LIVE: AtomicUsize = AtomicUsize::new(0);
pub fn now() -> u64 {
    #[cfg(feature = "sim-world")]
    if let Some(world_ns) = crate::sim_hooks::now_world_ns() {
        return world_ns;
    }
    sync::monotonic_ns()
}

/// Internal runtime turn clock read: honors `unit-check` model-checker clock
/// points and `sim-world` virtual clocks, and otherwise reuses the active
/// worker turn's bounded monotonic clock cache.
#[inline(always)]
pub(super) fn turn_now() -> u64 {
    #[cfg(feature = "unit-check")]
    {
        now()
    }
    #[cfg(not(feature = "unit-check"))]
    {
        crate::tasks::clock::turn_monotonic_ns()
    }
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
    let (_, unit_ptr, turn_ptr) = crate::worker_tls::unit_turn_snapshot();
    // SAFETY: called on the unit's own stack while it runs.
    let u = unsafe { &*unit_ptr.cast::<Unit>() };
    let turn = unsafe { &*turn_ptr.cast::<WorkerTurn>() };
    u.note_park();
    // PACK-18: a Unit's first wait on its stack draws on a budget. Past it
    // the Unit's own execution stops by name; no other Unit is refused.
    if !turn.stackful.get() {
        let ended = u.execution().is_ended();
        if !with_pool(|p| p.memory.admit_stackful(ended)) {
            crate::run_stop::record(crate::run_stop::Stop::from_static(b"StackfulUnits"));
            return;
        }
        turn.stackful.set(true);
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

    pub(super) fn last_worker(&self, workers: usize) -> Option<usize> {
        let ix = self.wake().last_worker.load(Ordering::Relaxed);
        (ix != NONE && (ix as usize) < workers).then_some(ix as usize)
    }

    fn record_worker(&self, ix: usize) {
        let ix = ix as u32;
        if self.wake().last_worker.load(Ordering::Relaxed) != ix {
            self.wake().last_worker.store(ix, Ordering::Relaxed);
        }
    }
}

fn preferred_worker(p: &Pool, up: UnitPointer<Unit>) -> Option<usize> {
    // SAFETY: `up` is a live queued Unit pointer held by the caller before push.
    unsafe { &*up.0 }.last_worker(p.w)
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
    with_installed_pool(|p| {
        let Some(peer) = p.units.get(key.slot()) else {
            return false;
        };
        let running = || matches!(peer.state().load(Ordering::Relaxed), RUNNING | NOTIFIED);
        if p.total_slots() == 1 || peer.key() != key || !running() || ptr::eq(&*peer, cur()) {
            return false;
        }
        let ix = worker_ix();
        if ix >= p.total_slots() {
            return false;
        }
        let dedicated = p.is_dedicated_slot(ix);
        for _ in 0..CONNECTION_SPINS {
            if (!dedicated && work_waiting(p, ix)) || !running() {
                break;
            }
            if ready() {
                return true;
            }
            std::hint::spin_loop();
        }
        false
    })
    .unwrap_or(false)
}

/// Requeue the running unit when another unit waits and its slice is over.
pub fn maybe_yield() {
    (pool_hooks().maybe_yield)();
}

fn yield_unit_if_needed() {
    let (ix, unit_ptr, turn_ptr) = crate::worker_tls::unit_turn_snapshot();
    let decision = with_pool(|p| {
        // SAFETY: called on the unit's own stack while it runs.
        let turn = unsafe { &*turn_ptr.cast::<WorkerTurn>() };
        if p.is_dedicated_slot(ix) {
            poll::check_slot_if_due_dedicated(p, ix, turn);
            return None;
        }
        let Some(private) = p.work.private(ix) else {
            return Some(false);
        };
        let mut has_private = !private.load(Ordering::Relaxed).is_null();
        let mut sampled_now = None;
        if p.work.queued(Ordering::Relaxed) == 0 && !has_private {
            let sample = poll::poll_slice_if_due(p, ix, turn, private)?;
            has_private = !private.load(Ordering::Relaxed).is_null();
            sampled_now = Some(sample);
        }
        let mut t = sampled_now.unwrap_or_else(turn_now);
        // Past the grace, a woken unit goes where an idle, searching, or unspawned
        // worker can take it. With none, it stays first in line for this worker.
        let free = p.nsleep.load(Ordering::SeqCst) + p.searching.load(Ordering::SeqCst) > 0
            || p.workers.has_unspawned(p.w);
        if free && has_private {
            let mut shared = p
                .work
                .share_private_from(ix, t.saturating_sub(LIFO_GRACE_NS), |up| {
                    preferred_worker(p, up)
                });
            // If a cached turn sample has not yet crossed the 3 us grace, sample
            // the real clock so a woken unit is never held past LIFO_GRACE_NS.
            if shared.is_none() {
                t = now();
                shared = p
                    .work
                    .share_private_from(ix, t.saturating_sub(LIFO_GRACE_NS), |up| {
                        preferred_worker(p, up)
                    });
            }
            if let Some(preferred) = shared {
                notify_worker(p, 0, preferred);
            }
        }
        if free && p.work.queued(Ordering::Relaxed) > 0 {
            notify_worker(p, 0, None);
        }
        // A turn that started without competition did not claim a timed slice.
        // If work has arrived since then, yield at this checkpoint.
        if turn
            .slice_start
            .get()
            .is_some_and(|start| t.saturating_sub(start) < SLICE_NS)
        {
            return None;
        }
        // A queued Unit holds its stack: past the budget it runs on instead.
        if !turn.stackful.get() {
            if !p.memory.admit_stackful(false) {
                // This sender cannot leave its stack. A private helper would be
                // inaccessible to another worker until the sender next parks.
                let preferred = p
                    .work
                    .share_private(ix, |up| preferred_worker(p, up))
                    .flatten();
                notify_worker(p, 0, preferred);
                return None;
            }
            turn.stackful.set(true);
        }
        Some(true)
    });
    if let Some(local) = decision {
        if !local {
            return requeue_detached();
        }
        bump(S_YIELDS);
        // SAFETY: called on the unit's own stack while it runs.
        leave(unsafe { &*unit_ptr.cast::<Unit>() }, After::Yield);
    }
}

#[cold]
fn requeue_detached() {
    if on_unit() {
        // SAFETY: this worker holds the Unit through the switch.
        let unit = unsafe { &*cur() };
        if !unit.active_turn().stackful.replace(true) {
            with_pool(|p| {
                p.memory.admit_stackful(true);
            });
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
        with_pool(|p| enqueue(p, u));
    }
}

fn wake_unit(key: UnitKey) {
    // A reused slot holds a later generation, which a stale key must not wake.
    with_installed_pool(|p| {
        if let Some(u) = p.units.get(key.slot())
            && u.key() == key
            && mark_ready(&u)
        {
            enqueue(p, &u);
        }
    });
}

#[cfg(feature = "unit-check")]
fn wake_id(id: u32) {
    wake_unit(UnitKey::new(id, 0));
}

fn enqueue(p: &Pool, u: &Unit) {
    #[cfg(feature = "sim-world")]
    if crate::sim_hooks::is_active() {
        crate::unit::wake_key(u.key());
        return;
    }
    #[cfg(feature = "testing")]
    observe::queued(u);
    if let Some(shard_ix) = u.dedicated_slot(p) {
        p.enqueue_dedicated(shard_ix, UnitPointer(u));
        return;
    }
    let (ix, sender, turn_ptr) = crate::worker_tls::unit_turn_snapshot();
    let turn = (ix < p.w && !sender.is_null()).then(turn_now);
    if let Some(at) = turn {
        // A local publication starts competition. Give the sender its normal
        // bounded slice so a following guest wait can park it in this turn.
        // SAFETY: only this worker executes the bound sender.
        let start = unsafe { &(*turn_ptr.cast::<WorkerTurn>()).slice_start };
        if start.get().is_none() {
            start.set(Some(at));
        }
    }
    p.work.enqueue(
        ix,
        turn,
        UnitPointer(u),
        |up| preferred_worker(p, up),
        |preferred| {
            if turn.is_none() {
                notify_worker(p, 0, preferred);
            }
        },
    );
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
    let (ix, unit_ptr, _) = crate::worker_tls::unit_turn_snapshot();
    !unit_ptr.is_null() && with_pool(|p| ix < p.total_slots())
}

#[path = "units_poll.rs"]
pub mod poll;
pub(crate) use hooks::{has_xready, take_xready};
#[cfg(not(test))]
use poll::check_slot;
pub use poll::set_allocator_collect_hook;
use poll::{collect_allocator, has_poll_sources, notify_worker, park_slot};
pub use poll::{here, wake_slot};
#[cfg(test)]
use tests::idle_search_check_slot as check_slot;

fn find(p: &Pool, ix: usize) -> Option<UnitPointer<Unit>> {
    p.work.find(
        ix,
        || fire_timers(p, ix),
        |up| preferred_worker(p, up),
        |preferred| notify_worker(p, 0, preferred),
        |queue| match queue {
            Queue::Private => bump_host(S_LIFO),
            Queue::Stolen => bump_host(S_STEALS),
            _ => {}
        },
        #[cfg(feature = "testing")]
        observe::found,
    )
}

/// Run one queued unit until it parks, yields or ends.
unsafe fn run_unit(p: &Pool, ix: usize, up: UnitPointer<Unit>, host: &mut *mut u8) {
    // SAFETY: the dequeued record is live; this worker alone dequeued it.
    unsafe {
        let u = &*up.0;
        let dedicated = p.is_dedicated_slot(ix);
        // We already claimed our next Unit. Wake a parked searcher for any
        // remaining stealable work before this guest can itself block.
        if !dedicated && p.work.queued(Ordering::SeqCst) != 0 {
            notify_worker(p, 0, None);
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
        u.record_worker(ix);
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
        // The worker's host stack does not move threads.
        let stop_fd = u
            .installed_extensions()
            .and_then(|ext| (*ext.local.get()).stop_fd.get())
            .unwrap_or(2);
        let prev_fd = crate::process::set_stop_fd_here(stop_fd);
        let timed = has_poll_sources(p, ix) || (!dedicated && work_waiting(p, ix));
        let slice_start = timed.then(now);
        let turn = WorkerTurn {
            host,
            saved_sp: stack.saved_sp(),
            job: Cell::new(job),
            stackful: Cell::new(stackful),
            after: Cell::new(After::Run),
            slice_start: Cell::new(slice_start),
        };
        crate::worker_tls::enter_unit_turn_here(
            up.0.cast_mut().cast(),
            u.key().0,
            (&raw const turn).cast(),
            slice_start,
            !cfg!(feature = "unit-check"),
        );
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
        crate::worker_tls::clear_unit_turn_here();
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
                let _ = push_unit(p, None, up);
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
                    let _ = push_unit(p, Some(ix), up);
                }
            }
            After::Run => crate::run_stop::stop_static(b"UnitLeftWithoutReason"),
        }
        // Between units the slot's own thread takes its readiness and fires
        // its timers: nobody else waits in its poller.
        poll::check_slot(p, ix);
        crate::worker_tls::leave_turn_clock_here();
    }
}

unsafe fn retire(p: &Pool, up: UnitPointer<Unit>) {
    unsafe { &*up.0 }.state().store(DONE, Ordering::SeqCst);
    if p.units.retire(up) {
        host_calls::stop_pool(p);
    }
}

#[cfg(test)]
#[path = "units_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "units_dedicated_tests.rs"]
mod dedicated_tests;
