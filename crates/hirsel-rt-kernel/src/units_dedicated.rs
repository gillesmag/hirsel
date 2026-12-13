//! Dedicated shard slots, topology layout resolution, eager startup, and
//! exclusive spin-then-park worker loop.
use super::{
    AtomicBool, AtomicPtr, CachePadded, CorePlan, DEFAULT_DEDICATED_SPIN_US, DedicatedConfig,
    Mutex, Pool, Unit, UnitPointer, UntiedPlan, WorkerLayout, fire_timers, here,
    launch::{
        ClearPoolTls, IDLE_SPIN_NS, StartGate, env_untied_workers, launch_with_initial_lane,
        pool_done, reserve_pool, resolve_workers, resolve_workers_with, try_launch,
        wait_start_gate,
    },
    memory, notify_worker, now,
    plan::{self, HostEnvelope, ReactorChoice},
    poll, report, run_unit, wake_slot, with_installed_pool,
};
use std::{
    ptr,
    sync::{Arc, atomic::Ordering, mpsc},
};

pub(super) struct DedicatedSlot {
    /// Physical CPU selected by `select_core_plan` (or `None` on Darwin).
    pub(super) cpu: Option<usize>,
    /// Host spin duration in microseconds while `leased == true`.
    pub(super) spin_us: u32,
    /// Single pending runnable Unit pointer (`null` when empty; depth <= 1, asserted by L2).
    pub(super) pending: AtomicPtr<Unit>,
    /// True while a Unit is actively leased to this shard; false => always park (0% CPU).
    pub(super) leased: AtomicBool,
    /// True while the shard thread is parked (or parking) in `poll_slot` and needs `wake_slot`.
    pub(super) parked: AtomicBool,
}

pub(super) struct DedicatedTable {
    pub(super) shards: Box<[CachePadded<DedicatedSlot>]>,
    /// Pool CPUs for general workers `0..p.w` and helper threads when `D > 0` on Linux.
    pool_cpus: Option<Vec<usize>>,
    /// Free shard offsets `0..shards.len()` (touched only at acquire and release).
    pub(super) free: Mutex<Vec<usize>>,
    /// Join handles for clean teardown in `JoinWorkers`.
    handles: std::sync::Mutex<Vec<std::thread::JoinHandle<()>>>,
}

impl DedicatedTable {
    pub(super) fn empty() -> Self {
        Self {
            shards: Box::default(),
            pool_cpus: None,
            free: Mutex::new(Vec::new()),
            handles: std::sync::Mutex::new(Vec::new()),
        }
    }

    pub(super) fn new(core_plan: &CorePlan, spin_us: u32) -> Self {
        let count = core_plan.dedicated_cpus.len();
        if count == 0 {
            return Self::empty();
        }
        let shards = core_plan
            .dedicated_cpus
            .iter()
            .map(|&cpu| {
                CachePadded(DedicatedSlot {
                    cpu,
                    spin_us,
                    pending: AtomicPtr::new(ptr::null_mut()),
                    leased: AtomicBool::new(false),
                    parked: AtomicBool::new(false),
                })
            })
            .collect::<Vec<_>>()
            .into_boxed_slice();
        let pool_cpus = (crate::host::sys::AFFINITY && !core_plan.pool_cpus.is_empty())
            .then(|| core_plan.pool_cpus.clone());
        // Pop returns lower offsets first (`0, 1, ...`).
        let free: Vec<usize> = (0..count).rev().collect();
        Self {
            shards,
            pool_cpus,
            free: Mutex::new(free),
            handles: std::sync::Mutex::new(Vec::new()),
        }
    }

    pub(super) fn is_empty(&self) -> bool {
        self.shards.is_empty()
    }

    pub(super) fn len(&self) -> usize {
        self.shards.len()
    }

    pub(super) fn pool_cpus(&self) -> Option<&[usize]> {
        self.pool_cpus.as_deref()
    }

    pub(super) fn push_handle(&self, handle: std::thread::JoinHandle<()>) {
        self.handles
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(handle);
    }

    #[expect(
        clippy::disallowed_methods,
        reason = "join every dedicated shard thread before resuming the first panic"
    )]
    pub(super) fn join_all(&self) -> Option<Box<dyn std::any::Any + Send>> {
        let handles = std::mem::take(
            &mut *self
                .handles
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        );
        let mut panic: Option<Box<dyn std::any::Any + Send>> = None;
        for handle in handles {
            if let Err(err) = handle.join()
                && panic.is_none()
            {
                panic = Some(err);
            }
        }
        panic
    }

    pub(super) fn acquire(&self) -> Option<usize> {
        let mut free = self
            .free
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let offset = free.pop()?;
        self.shards[offset].leased.store(true, Ordering::SeqCst);
        Some(offset)
    }

    pub(super) fn release(&self, p: &Pool, offset: usize) {
        let shard = &self.shards[offset];
        let shard_ix = p.w + offset;
        shard.leased.store(false, Ordering::SeqCst);
        {
            let mut free = self
                .free
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            free.push(offset);
        }
        if shard.parked.load(Ordering::SeqCst)
            && p.slots[shard_ix].next_timer.load(Ordering::SeqCst) != u64::MAX
        {
            wake_slot(p, shard_ix);
        }
    }
}

impl Pool {
    /// Total worker slots: `w` general work-stealing workers + `D` dedicated shards.
    #[inline(always)]
    pub fn total_slots(&self) -> usize {
        self.w + self.dedicated.len()
    }

    /// Number of dedicated shard slots configured in this pool (`0` when unconfigured).
    #[inline(always)]
    pub fn dedicated_shards(&self) -> usize {
        self.dedicated.len()
    }

    /// True when `ix` names a dedicated shard slot (`w .. w + D`).
    #[inline(always)]
    pub fn is_dedicated_slot(&self, ix: usize) -> bool {
        ix >= self.w && ix < self.total_slots()
    }

    pub(super) fn dedicated_pool_cpus(&self) -> Option<&[usize]> {
        self.dedicated.pool_cpus()
    }

    /// SeqCst store-then-load direct wake protocol for dedicated shard `shard_ix`.
    pub(super) fn enqueue_dedicated(&self, shard_ix: usize, up: UnitPointer<Unit>) {
        let shard = &self.dedicated.shards[shard_ix - self.w];
        let prev = shard.pending.swap(up.0.cast_mut(), Ordering::SeqCst);
        #[cfg(feature = "unit-check")]
        assert!(
            prev.is_null(),
            "dedicated shard {shard_ix} pending queue depth exceeded 1"
        );
        debug_assert!(prev.is_null());
        if shard.parked.load(Ordering::SeqCst) {
            wake_slot(self, shard_ix);
        }
    }

    pub(super) fn release_dedicated(&self, shard_offset: usize) {
        self.dedicated.release(self, shard_offset);
    }

    pub(super) fn wake_all_dedicated(&self) {
        for offset in 0..self.dedicated.len() {
            wake_slot(self, self.w + offset);
        }
    }
}

impl Unit {
    pub(super) fn dedicated_slot(&self, p: &Pool) -> Option<usize> {
        if p.dedicated.is_empty() {
            return None;
        }
        let ix = self.wake().last_worker.load(Ordering::Relaxed) as usize;
        (ix >= p.w && ix < p.total_slots()).then_some(ix)
    }
}

/// Route `up` to its dedicated shard if bound, otherwise to the general
/// `WorkQueues`. Returns `true` when `up` was pushed into `origin`'s local
/// general queue without calling `notify_worker`.
pub(super) fn push_unit(p: &Pool, origin: Option<usize>, up: UnitPointer<Unit>) -> bool {
    // SAFETY: `up` is a live QUEUED Unit owned by this push.
    if let Some(shard_ix) = unsafe { &*up.0 }.dedicated_slot(p) {
        p.enqueue_dedicated(shard_ix, up);
        false
    } else {
        // Dedicated shards (`ix >= p.w`) never push into a worker-local queue.
        let local = origin.filter(|&ix| ix < p.w);
        p.work.push(local, up);
        if local.is_none() {
            notify_worker(p, 0, unsafe { &*up.0 }.last_worker(p.w));
            false
        } else {
            true
        }
    }
}

/// Acquire a free dedicated shard offset (`0..D`) from the installed pool.
/// Returns `None` when no dedicated shards are configured or all are leased.
pub fn acquire_dedicated_shard() -> Option<usize> {
    with_installed_pool(|p| p.dedicated.acquire()).flatten()
}

/// Release a previously acquired dedicated shard offset back to the free list.
pub fn release_dedicated_shard(shard_offset: usize) {
    with_installed_pool(|p| p.release_dedicated(shard_offset));
}

/// Number of dedicated shards configured in the installed pool (`0` if none).
pub fn dedicated_shard_count() -> usize {
    with_installed_pool(|p| p.dedicated_shards()).unwrap_or(0)
}

/// Absolute worker slot index (`w + shard_offset`) of a dedicated shard offset.
pub fn dedicated_slot_of(shard_offset: usize) -> Option<usize> {
    with_installed_pool(|p| (shard_offset < p.dedicated_shards()).then_some(p.w + shard_offset))
        .flatten()
}

/// True when the current thread is running a Unit on a dedicated shard slot.
pub(crate) fn on_dedicated_slot() -> bool {
    let (ix, unit_ptr, _) = crate::worker_tls::unit_turn_snapshot();
    !unit_ptr.is_null() && with_installed_pool(|p| p.is_dedicated_slot(ix)).unwrap_or(false)
}

/// Pure helper for [`resolve_worker_layout`]: computes the SMT-safe `CorePlan`
/// first when `dedicated.cores > 0`, then derives the general worker pool count
/// from `|pool_cpus|` (never logical `C - P - D`).
#[allow(clippy::too_many_arguments)]
pub fn resolve_worker_layout_with(
    configured: u64,
    pinned_lanes: usize,
    env_override: Option<usize>,
    allowed_cpus: &[usize],
    dedicated: DedicatedConfig,
    affinity: bool,
    siblings_of: impl Fn(usize) -> Vec<usize>,
    isolated: &[usize],
    launcher_override: Option<CorePlan>,
) -> Result<(WorkerLayout, CorePlan), String> {
    if dedicated.cores == 0 {
        let pool = resolve_workers_with(configured, pinned_lanes, env_override, allowed_cpus.len());
        return Ok((
            WorkerLayout { pool, shards: 0 },
            CorePlan {
                dedicated_cpus: Vec::new(),
                pool_cpus: allowed_cpus.to_vec(),
            },
        ));
    }
    let core_plan = plan::select_core_plan_with(
        allowed_cpus,
        dedicated.cores,
        pinned_lanes,
        affinity,
        siblings_of,
        isolated,
        launcher_override,
    )?;
    let pool = resolve_workers_with(
        configured,
        pinned_lanes,
        env_override,
        core_plan.pool_cpus.len(),
    );
    Ok((
        WorkerLayout {
            pool,
            shards: dedicated.cores,
        },
        core_plan,
    ))
}

/// Resolve both general pool workers and dedicated shards together, computing
/// the SMT-safe `CorePlan` first when `dedicated.cores > 0`. When
/// `dedicated.cores == 0`, preserves the exact `resolve_workers` fast path.
pub fn resolve_worker_layout(
    configured: u64,
    pinned_lanes: usize,
    dedicated: DedicatedConfig,
    launcher_override: Option<CorePlan>,
) -> Result<(WorkerLayout, CorePlan), String> {
    if dedicated.cores == 0 {
        return Ok((
            WorkerLayout {
                pool: resolve_workers(configured, pinned_lanes),
                shards: 0,
            },
            CorePlan {
                dedicated_cpus: Vec::new(),
                pool_cpus: Vec::new(),
            },
        ));
    }
    let allowed = crate::host::sys::allowed_cpus();
    let core_plan =
        plan::select_core_plan(&allowed, dedicated.cores, pinned_lanes, launcher_override)?;
    let pool = resolve_workers_with(
        configured,
        pinned_lanes,
        env_untied_workers(),
        core_plan.pool_cpus.len(),
    );
    Ok((
        WorkerLayout {
            pool,
            shards: dedicated.cores,
        },
        core_plan,
    ))
}

/// Run `run` as `k` root units with optional dedicated shards (`dedicated.cores`).
/// When `dedicated.cores == 0`, preserves the exact zero-shard launch path.
/// Any core-plan, thread, affinity, or poller setup failure fails before `run`
/// with `NOT_STARTED`.
pub fn launch_with_dedicated(
    k: usize,
    configured_workers: u64,
    dedicated: DedicatedConfig,
    launcher_override: Option<CorePlan>,
    root_limit: u64,
    stderr_fd: i32,
    run: &(dyn Fn() -> u8 + Sync),
) -> u8 {
    match try_launch_with_dedicated(
        k,
        configured_workers,
        dedicated,
        launcher_override,
        root_limit,
        run,
    ) {
        Ok(status) => status,
        Err(error) => {
            crate::process::diagnostic(stderr_fd, format!("not started: {error}\n").as_bytes());
            crate::process::NOT_STARTED
        }
    }
}

fn try_launch_with_dedicated(
    k: usize,
    configured_workers: u64,
    dedicated: DedicatedConfig,
    launcher_override: Option<CorePlan>,
    root_limit: u64,
    run: &(dyn Fn() -> u8 + Sync),
) -> Result<u8, String> {
    if k == 0 {
        return Err("program launch requires a root Unit".into());
    }
    if dedicated.cores == 0 {
        let w = resolve_workers(configured_workers, 0);
        return try_launch(k, w, root_limit, run);
    }
    let _reservation = reserve_pool()?;
    let (layout, core_plan) =
        resolve_worker_layout(configured_workers, 0, dedicated, launcher_override)?;
    let (plan, pollers) =
        prepare_pool_with_dedicated(k, layout.pool, layout.shards, root_limit, None)?;
    launch_with_initial_lane(
        plan,
        pollers,
        Some((core_plan, dedicated.spin_us)),
        run,
        IDLE_SPIN_NS,
        None,
    )
}

pub(super) fn prepare_pool_with_dedicated(
    k: usize,
    w: usize,
    dedicated_shards: usize,
    root_limit: u64,
    foreign: Option<&crate::foreign::Plan<'_>>,
) -> Result<(UntiedPlan, Arc<hirsel_rt_reactor::SlotPollers>), String> {
    let host = HostEnvelope::observe().map_err(|e| format!("untied host envelope: {e}"))?;
    let choice = ReactorChoice::configured().map_err(|e| e.to_string())?;
    let reservation = foreign
        .map(|foreign| foreign.reservation(host))
        .transpose()
        .map_err(|e| format!("foreign helpers: {e}"))?
        .unwrap_or_default();
    let derive = |choice| {
        UntiedPlan::with_dedicated(
            k,
            w,
            dedicated_shards,
            root_limit,
            host,
            choice,
            reservation,
        )
        .map_err(|error| {
            if reservation.threads == 0 {
                error
            } else {
                format!("foreign helpers: {error}")
            }
        })
    };
    let mut plan = derive(choice)?;
    let total_slots = plan.total_slots();
    // One poller per worker slot (`w + D`) for the descriptors its units register.
    let pollers = hirsel_rt_reactor::slot_pollers(total_slots, plan.reactor, here)
        .map_err(|e| format!("untied pollers for {total_slots} workers: {e}"))?;
    // The process's reactor fell back where the plan funded rings: plan for
    // readiness pollers, carrying the pollers' reason.
    if let hirsel_rt_reactor::Choice::Readiness(why) = pollers.choice()
        && plan.reactor.readiness.is_none()
    {
        plan = derive(ReactorChoice::Readiness(why))?;
    }
    Ok((plan, pollers))
}

/// Launch a pre-derived `UntiedPlan` with explicit dedicated-shard configuration.
pub fn launch_planned_with_dedicated(
    plan: UntiedPlan,
    pollers: Arc<hirsel_rt_reactor::SlotPollers>,
    core_plan: CorePlan,
    spin_us: u32,
    run: &(dyn Fn() -> u8 + Sync),
    spin_ns: u64,
) -> Result<u8, String> {
    let _reservation = reserve_pool()?;
    launch_with_initial_lane(
        plan,
        pollers,
        Some((core_plan, spin_us)),
        run,
        spin_ns,
        None,
    )
}

pub(super) fn build_dedicated_table(
    plan: &UntiedPlan,
    dedicated: Option<(CorePlan, u32)>,
) -> Result<DedicatedTable, String> {
    match dedicated {
        Some((core_plan, spin_us)) if plan.dedicated_shards > 0 => {
            if core_plan.dedicated_cpus.len() != plan.dedicated_shards {
                return Err(format!(
                    "dedicated core plan mismatch: plan has {} shards, core plan has {}",
                    plan.dedicated_shards,
                    core_plan.dedicated_cpus.len()
                ));
            }
            Ok(DedicatedTable::new(&core_plan, spin_us))
        }
        _ if plan.dedicated_shards > 0 => Ok(DedicatedTable::new(
            &CorePlan {
                dedicated_cpus: vec![None; plan.dedicated_shards],
                pool_cpus: Vec::new(),
            },
            DEFAULT_DEDICATED_SPIN_US,
        )),
        _ => Ok(DedicatedTable::empty()),
    }
}

/// Spawn all eager dedicated shard threads (`0..D`) sharing the startup
/// `StartGate` and readiness channel. Does nothing when `D == 0`.
pub(super) fn spawn_dedicated_shards(
    p: &Arc<Pool>,
    start: &Arc<StartGate>,
    started: &mpsc::Sender<Result<(), String>>,
) -> Result<usize, String> {
    let shards = p.dedicated.len();
    for offset in 0..shards {
        let ix = p.w + offset;
        let shard_pool = Arc::clone(p);
        let shard_start = Arc::clone(start);
        let started = started.clone();
        let handle = std::thread::Builder::new()
            .name(format!("hirsel-d{offset}"))
            .stack_size(p.plan.worker_stack_bytes)
            .spawn(move || {
                let prepared = (|| -> Result<crate::fiber::Alternate, String> {
                    let alternate =
                        crate::fiber::Alternate::install().map_err(|s| s.name().to_owned())?;
                    if let Some(cpu) = shard_pool.dedicated.shards[offset].cpu {
                        crate::host::sys::pin_current_thread_to_cpu(cpu)?;
                    }
                    let poller = shard_pool
                        .pollers
                        .get_or_init(ix)
                        .map_err(|e| format!("dedicated shard {offset} poller: {e}"))?;
                    shard_pool.slots[ix].init_poller(poller);
                    shard_pool.memory.ensure_spare(ix);
                    Ok(alternate)
                })();
                let _ = started.send(prepared.as_ref().map(|_| ()).map_err(Clone::clone));
                drop(started);
                if wait_start_gate(&shard_start)
                    && let Ok(alternate) = prepared
                {
                    dedicated_worker_main(&shard_pool, ix);
                    drop(alternate);
                }
            })
            .map_err(|error| format!("dedicated shard {offset}: {error}"))?;
        p.dedicated.push_handle(handle);
    }
    Ok(shards)
}

#[cfg(feature = "unit-check")]
pub(super) fn dedicated_worker_main_check(p: &Pool, ix: usize) {
    dedicated_worker_main(p, ix);
}

/// Exclusive loop for dedicated shard `ix` (`p.w .. p.total_slots()`):
/// never steals from or pushes into `WorkQueues`, spins calling
/// `poll_slot(p, ix, Some(0))` directly up to `spin_us` us while leased,
/// and always parks at 0% CPU when unleased or once `spin_us` elapses.
fn run_dedicated_slot(p: &Pool, ix: usize) {
    crate::worker_tls::set_worker_ix_here(ix);
    crate::worker_tls::set_pool_here(std::ptr::from_ref(p).cast());
    let _clear_pool = ClearPoolTls;
    let shard = &p.dedicated.shards[ix - p.w];
    let spin_ns = u64::from(shard.spin_us) * 1_000;
    let mut host: *mut u8 = std::ptr::null_mut();
    let mut arena_warmed = false;
    loop {
        let ptr = shard.pending.swap(std::ptr::null_mut(), Ordering::SeqCst);
        if !ptr.is_null() {
            // SAFETY: a queued dedicated Unit owned by this shard.
            unsafe { run_unit(p, ix, UnitPointer(ptr), &mut host) };
            continue;
        }
        if pool_done(p) {
            break;
        }
        if !arena_warmed {
            arena_warmed = true;
            memory::warm_arena();
        }
        if spin_ns > 0 && shard.leased.load(Ordering::Acquire) {
            let t0 = now();
            loop {
                if !shard.pending.load(Ordering::Acquire).is_null()
                    || pool_done(p)
                    || !shard.leased.load(Ordering::Acquire)
                {
                    break;
                }
                // Direct non-blocking poll (never `check_slot`, which throttles
                // epoll/kqueue to POLL_EVERY_NS = 100 us).
                let _ = poll::poll_slot(p, ix, Some(0));
                fire_timers(p, ix);
                if !shard.pending.load(Ordering::Acquire).is_null() || pool_done(p) {
                    break;
                }
                if now().saturating_sub(t0) >= spin_ns {
                    break;
                }
                std::hint::spin_loop();
            }
            if !shard.pending.load(Ordering::Acquire).is_null() {
                continue;
            }
            if pool_done(p) {
                break;
            }
        }
        shard.parked.store(true, Ordering::SeqCst);
        if !shard.pending.load(Ordering::SeqCst).is_null() || pool_done(p) {
            shard.parked.store(false, Ordering::Relaxed);
            continue;
        }
        let timeout = if shard.leased.load(Ordering::Acquire) {
            let nt = p.slots[ix].next_timer.load(Ordering::SeqCst);
            (nt != u64::MAX).then(|| nt.saturating_sub(now()))
        } else {
            None
        };
        crate::code::worker_park();
        let _ = poll::poll_slot(p, ix, timeout);
        shard.parked.store(false, Ordering::Relaxed);
        fire_timers(p, ix);
    }
}

fn dedicated_worker_main(p: &Pool, ix: usize) {
    #[cfg(feature = "prof")]
    let _worker_profile = crate::prof::Worker::enter();
    run_dedicated_slot(p, ix);
    if p.slots[ix].poller().drain_files().is_err() {
        std::process::abort();
    }
    report::flush_worker();
    #[cfg(feature = "testing")]
    super::observe::flush();
}
