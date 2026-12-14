//! Single-worker deterministic Unit pool launcher (`sim-world`).
//!
//! Runs all Units cooperatively on the calling OS thread (`w = 1`) with:
//! - zero worker threads,
//! - zero `memory_thread` (memory maps/reclaims run synchronously inline),
//! - zero `SlotPollers` OS descriptors,
//! - zero `Helpers` off-slot OS threads,
//! - `spin_peer` disabled,
//! - and full cooperative preemption at every crossing point and step slice.
use super::{
    After, Dispatch, Job, LIVE, PARKED, Pool, QUEUED, RUNNING, Unit, UnitPin, WorkerTurn,
    directory::create_unit,
    install_pool,
    launch::{Installation, new_pool, reserve_pool},
    mark_ready,
    plan::{HostEnvelope, ReactorChoice, UntiedPlan},
    pool, retire, start_turn,
};
use crate::{
    run_stop::{Execution, ExecutionScope, Stop},
    sim_hooks::SimUnitId,
    unit::{UnitKey, work::UnitPointer},
};
use std::{cell::Cell, ptr, sync::atomic::Ordering};

/// Next scheduling action returned by `SimDriver::next_step`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SimNext {
    /// Run or resume the Unit identified by `(key, sim_id)` for one turn.
    Run(UnitKey, SimUnitId),
    /// An in-flight arrival was delivered; poll `next_step` again.
    Delivered,
    /// All Units finished cleanly (whole-world quiescence with zero live Units).
    Done,
    /// Whole-world quiescence reached with live parked Units remaining and no
    /// outside wake possible.
    Deadlock(String),
    /// Whole-world quiescence reached while a live Unit still holds outside
    /// work (`tasks::Outside`): a host completion can still wake it, so the
    /// simulator cannot prove deadlock.
    OutsideWait(String),
}

/// Terminal outcome of a `launch_sim` execution.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SimLaunchOutcome {
    /// All Units completed normally; carries the worst exit status.
    Exited(u8),
    /// The run ended with a runtime `Stop`.
    Stopped(Stop),
    /// Whole-world `SimDeadlock` detected; carries structured diagnostic text.
    Deadlock(String),
    /// The simulator ran out of moves while outside work could still wake a
    /// live Unit; deadlock is unproven. Carries structured diagnostic text.
    OutsideWait(String),
}

/// Bridge implemented by `hirsel-rt-sim` to drive the single-worker Unit pool.
pub trait SimDriver {
    /// A running Unit yielded at a crossing point or step slice.
    fn on_unit_yielded(&mut self, key: UnitKey);
    /// A running Unit parked (or vacated its turn stack) with an optional deadline.
    fn on_unit_parked(&mut self, key: UnitKey, deadline: Option<u64>);
    /// A Unit completed (`After::Done`).
    fn on_unit_finished(&mut self, key: UnitKey);
    /// Pick the next scheduling step (deliver an arrival, run a Unit, finish, or deadlock).
    fn next_step(&mut self) -> SimNext;
    /// All remaining live keys tracked by the driver, in canonical ascending `SimUnitId` order,
    /// used during teardown after `SimDeadlock`, `SimOutsideWait` or `RunStop`.
    fn live_unit_keys(&self) -> Vec<UnitKey>;
    /// Called before tearing down any remaining parked Units so in-flight arrivals
    /// (which may reference `ConnCore` slots owned by live Units) are dropped safely first.
    fn on_teardown(&mut self);
}

enum TurnOutcome {
    Yielded,
    Parked(Option<u64>),
    Done,
}

/// True when the current thread is currently executing inside a simulated Unit turn.
#[inline(always)]
pub fn in_sim_turn() -> bool {
    let (_, unit, turn) = crate::worker_tls::unit_turn_snapshot();
    !turn.is_null() && crate::unit::untied() && !unit.is_null()
}

/// Mark the pool Unit at `key` ready (`PARKED -> QUEUED` or `RUNNING -> NOTIFIED`).
/// Returns `true` if the Unit transitioned out of `PARKED`.
pub fn wake_unit_phase(key: UnitKey) -> bool {
    if let Some(p) = super::hooks::installed_pool()
        && let Some(u) = p.units.get(key.slot())
        && u.key() == key
    {
        return mark_ready(&u);
    }
    false
}

/// Force a parked Unit's phase word to `QUEUED` (used when `DeliverArrival` wakes a
/// Unit whose port had not yet armed when the arrival was delivered).
pub fn mark_unit_queued(key: UnitKey) {
    let _ = wake_unit_phase(key);
}

/// Park the currently running simulated Unit on its turn stack.
/// No-op when called outside an active `launch_sim` turn (e.g. direct `SimSession` unit tests).
pub fn park_current_turn(deadline: Option<u64>) {
    if !in_sim_turn() {
        return;
    }
    // SAFETY: `in_sim_turn()` guarantees we are on this Unit's active turn stack.
    let u = unsafe { &*super::cur() };
    u.note_park();
    if !u.active_turn().stackful.get() {
        let _ = pool().memory.admit_stackful(true);
        u.active_turn().stackful.set(true);
    }
    super::leave(u, After::Wait(deadline));
}

/// Cooperatively yield the currently running simulated Unit back to `SimCoordinator`.
/// Safely saves and restores active guest-task TLS (`CURRENT`, `Funding`) if called from
/// inside a guest task crossing point (`conn_send`, `conn_receive`, `spawn_unit`, etc.).
/// No-op when called outside an active `launch_sim` turn or inside a provider callback.
pub fn yield_current_unit() {
    if !in_sim_turn() || !crate::tasks::callback_task_is_null() {
        return;
    }
    let task = crate::tasks::current_task();
    if !task.is_null() {
        crate::tasks::leave_task_tls_for_sim();
        crate::funding::Funding::unbind();
        yield_turn_stack();
        // SAFETY: `task` was suspended above on this exact stack and resumes here.
        unsafe { crate::tasks::resume_task_tls_for_sim(task) };
    } else {
        yield_turn_stack();
    }
}

fn yield_turn_stack() {
    // SAFETY: `in_sim_turn()` guarantees we are on this Unit's active turn stack.
    let u = unsafe { &*super::cur() };
    if !u.active_turn().stackful.get() {
        let _ = pool().memory.admit_stackful(true);
        u.active_turn().stackful.set(true);
    }
    super::leave(u, After::Yield);
}

/// Run `k` root Units running `run` on a single simulated worker (`w = 1`, zero OS threads).
///
/// The caller must have already installed `SimHooks`, `PoolHooks::for_sim`, and
/// `Wake` (via `SimSession::enter`) on the current thread.
pub fn launch_sim(
    k: usize,
    root_limit: u64,
    run: &(dyn Fn() -> u8 + Sync),
    driver: &mut dyn SimDriver,
) -> Result<SimLaunchOutcome, String> {
    if k == 0 {
        return Err("simulated launch requires at least one root Unit".into());
    }
    let _reservation = reserve_pool()?;
    crate::fiber::arm_embedded().map_err(|e| Stop::from(e).name().to_owned())?;
    let _alt = crate::fiber::Alternate::install_if_needed().map_err(|s| s.name().to_owned())?;

    let host = HostEnvelope::observe().map_err(|e| format!("sim host envelope: {e}"))?;
    let plan = UntiedPlan::derive(
        k,
        1,
        root_limit,
        host,
        ReactorChoice::Readiness(hirsel_rt_reactor::Fallback::Planned),
    )?;
    // Zero OS pollers (no epoll/io_uring/eventfd file descriptors).
    let pollers = hirsel_rt_reactor::slot_readiness_pollers(0, super::here)
        .map_err(|e| format!("sim empty pollers: {e}"))?;

    // SAFETY: `launch_sim` completes or tears down all Units before returning.
    let run_static: &'static (dyn Fn() -> u8 + Sync) = unsafe { std::mem::transmute(run) };
    let execution = Execution::for_sim_units(run_static);

    install_pool(new_pool(plan, pollers, 0)?)?;
    let _installation = Installation;
    LIVE.store(k, Ordering::SeqCst);

    let prev_worker = crate::worker_tls::replace_worker_ix_here(0);
    struct WorkerReset(usize);
    impl Drop for WorkerReset {
        fn drop(&mut self) {
            crate::worker_tls::set_worker_ix_here(self.0);
        }
    }
    let _worker_reset = WorkerReset(prev_worker);

    // SAFETY: pool and sim hooks are installed on this thread.
    unsafe { crate::unit::enable_pool() };
    for i in 0..k {
        create_unit(i as u32, &execution);
    }

    let p = pool();
    run_sim_loop(&p, &execution, driver)
}

/// Run a fixed set of independent `Job` root Units on a single simulated worker
/// (`w = 1`, zero OS threads). Ideal for deterministic multi-Unit Rust runtime tests.
pub fn launch_sim_jobs(
    root_limit: u64,
    jobs: Vec<Job>,
    driver: &mut dyn SimDriver,
) -> Result<SimLaunchOutcome, String> {
    let k = jobs.len();
    if k == 0 {
        return Err("simulated launch requires at least one Unit job".into());
    }
    let _reservation = reserve_pool()?;
    crate::fiber::arm_embedded().map_err(|e| Stop::from(e).name().to_owned())?;
    let _alt = crate::fiber::Alternate::install_if_needed().map_err(|s| s.name().to_owned())?;

    let host = HostEnvelope::observe().map_err(|e| format!("sim host envelope: {e}"))?;
    let plan = UntiedPlan::derive(
        k,
        1,
        root_limit,
        host,
        ReactorChoice::Readiness(hirsel_rt_reactor::Fallback::Planned),
    )?;
    let pollers = hirsel_rt_reactor::slot_readiness_pollers(0, super::here)
        .map_err(|e| format!("sim empty pollers: {e}"))?;

    let execution = Execution::contained();
    install_pool(new_pool(plan, pollers, 0)?)?;
    let _installation = Installation;
    LIVE.store(k, Ordering::SeqCst);

    let prev_worker = crate::worker_tls::replace_worker_ix_here(0);
    struct WorkerReset(usize);
    impl Drop for WorkerReset {
        fn drop(&mut self) {
            crate::worker_tls::set_worker_ix_here(self.0);
        }
    }
    let _worker_reset = WorkerReset(prev_worker);

    // SAFETY: pool and sim hooks are installed on this thread.
    unsafe { crate::unit::enable_pool() };
    let p = pool();
    for (i, job) in jobs.into_iter().enumerate() {
        create_job_unit(&p, i as u32, &execution, job);
    }

    run_sim_loop(&p, &execution, driver)
}

fn create_job_unit(p: &Pool, id: u32, execution: &Execution, job: Job) {
    let key = p.units.claim_initial_key(id, execution);
    let record = UnitPin::dormant(Unit::unpublished());
    super::directory::publish_initial_job(
        p,
        record,
        key,
        crate::readiness::quiescence::RunView::new(),
        execution,
        Dispatch::Job(job),
    );
}

fn run_sim_loop(
    p: &Pool,
    execution: &Execution,
    driver: &mut dyn SimDriver,
) -> Result<SimLaunchOutcome, String> {
    let mut host: *mut u8 = ptr::null_mut();
    let mut quiescent: Option<SimLaunchOutcome> = None;

    loop {
        if execution.is_ended() || LIVE.load(Ordering::SeqCst) == 0 {
            break;
        }
        match driver.next_step() {
            SimNext::Delivered => continue,
            SimNext::Done => break,
            SimNext::Deadlock(diagnostic) => {
                quiescent = Some(SimLaunchOutcome::Deadlock(diagnostic));
                execution
                    .generation
                    .end
                    .record_stop(Stop::from_static(b"SimDeadlock"));
                break;
            }
            SimNext::OutsideWait(diagnostic) => {
                quiescent = Some(SimLaunchOutcome::OutsideWait(diagnostic));
                execution
                    .generation
                    .end
                    .record_stop(Stop::from_static(b"SimOutsideWait"));
                break;
            }
            SimNext::Run(key, _sim_id) => {
                let Some(unit) = p.units.get(key.slot()) else {
                    continue;
                };
                if unit.key() != key {
                    continue;
                }
                // SAFETY: single simulated worker holds sole custody of `unit`.
                let outcome = unsafe { run_sim_unit(p, UnitPointer(&*unit), &mut host) };
                match outcome {
                    TurnOutcome::Yielded => driver.on_unit_yielded(key),
                    TurnOutcome::Parked(deadline) => driver.on_unit_parked(key, deadline),
                    TurnOutcome::Done => driver.on_unit_finished(key),
                }
            }
        }
    }

    // Teardown: first drop any remaining in-flight arrivals while live Units and their
    // `ConnCore` allocations are still pinned, then cleanly retire any remaining Units.
    driver.on_teardown();
    let remaining = driver.live_unit_keys();
    for key in remaining {
        let Some(unit) = p.units.get(key.slot()) else {
            continue;
        };
        if unit.key() != key {
            continue;
        }
        if execution.is_ended() {
            // Give language Units one teardown turn to observe `is_ended()` and drop stacks cleanly.
            let _ = mark_ready(&unit);
            // SAFETY: single worker owns this remaining Unit during teardown.
            let outcome = unsafe { run_sim_unit(p, UnitPointer(&*unit), &mut host) };
            if matches!(outcome, TurnOutcome::Done) {
                driver.on_unit_finished(key);
                continue;
            }
        }
        // Raw host/test Units still parked after stop: retire directly to release stacks & pins.
        if let Some(unit) = p.units.get(key.slot())
            && unit.key() == key
        {
            // SAFETY: sole owner retiring an abandoned Unit during teardown.
            unsafe { retire(p, UnitPointer(&*unit)) };
            driver.on_unit_finished(key);
        }
    }

    if let Some(outcome) = quiescent {
        return Ok(outcome);
    }
    if let Some(stop) = execution.stop() {
        return Ok(SimLaunchOutcome::Stopped(stop));
    }
    Ok(SimLaunchOutcome::Exited(
        execution.worst.load(Ordering::Relaxed),
    ))
}

/// Run one turn of `up` on the single simulated worker (`ix = 0`) until it yields,
/// parks, vacates, or ends. Zero OS poller checks or wall-clock timers.
unsafe fn run_sim_unit(p: &Pool, up: UnitPointer<Unit>, host: &mut *mut u8) -> TurnOutcome {
    // SAFETY: single simulated worker holds exclusive ownership of `up`.
    unsafe {
        let u = &*up.0;
        let _execution = ExecutionScope::enter(u.execution());
        let _prior = u.state().swap(RUNNING, Ordering::SeqCst);
        if u.wake().inside.swap(true, Ordering::Acquire) {
            eprintln!("sim: law 1 violated: unit {} entered twice", u.id());
            std::process::abort();
        }
        let (stack, job, stackful) = match u.take_dispatch() {
            Dispatch::Suspended(stack) => (stack, None, true),
            dispatch => match start_turn(p, 0, u) {
                Ok(stack) => (stack, dispatch.into_job(), false),
                Err(stop) => {
                    crate::run_stop::record(stop);
                    drop(dispatch);
                    u.wake().inside.store(false, Ordering::Release);
                    drop(_execution);
                    retire(p, up);
                    return TurnOutcome::Done;
                }
            },
        };

        crate::unit::bind(up.0.cast_mut().cast(), u.key());
        let stop_fd = u
            .installed_extensions()
            .and_then(|ext| (*ext.local.get()).stop_fd.get())
            .unwrap_or(2);
        let prev_fd = crate::process::set_stop_fd_here(stop_fd);
        let turn = WorkerTurn {
            host,
            saved_sp: stack.saved_sp(),
            job: Cell::new(job),
            stackful: Cell::new(stackful),
            after: Cell::new(After::Run),
            slice_start: Cell::new(None),
        };
        crate::worker_tls::set_turn_here((&raw const turn).cast());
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
        crate::unit::bind(ptr::null_mut(), UnitKey::NONE);
        crate::worker_tls::set_turn_here(ptr::null());
        u.execution().exit_on_foreign_stop();
        if matches!(after, After::Done(_) | After::Vacate(_)) {
            u.sanitizer.clear();
            if turn.stackful.get() {
                p.memory.release_stackful();
            }
            p.memory.put_turn_stack(0, stack);
        } else {
            debug_assert!(turn.stackful.get());
            if !stackful {
                p.memory.refill_spare(0);
            }
            u.set_dispatch(Dispatch::Suspended(stack));
        }
        u.wake().inside.store(false, Ordering::Release);
        drop(_execution);

        match after {
            After::Done(status) => {
                u.execution().worst.fetch_max(status, Ordering::Relaxed);
                if let Some(ext) = u.installed_extensions() {
                    drop(std::mem::take(&mut *ext.local.get()));
                }
                retire(p, up);
                TurnOutcome::Done
            }
            After::Yield => {
                u.state().swap(QUEUED, Ordering::SeqCst);
                TurnOutcome::Yielded
            }
            After::Wait(deadline) | After::Vacate(deadline) => {
                if u.state()
                    .compare_exchange(RUNNING, PARKED, Ordering::AcqRel, Ordering::Acquire)
                    .is_err()
                {
                    // Woken while running (`NOTIFIED`): keep runnable rather than losing the wake.
                    u.state().swap(QUEUED, Ordering::SeqCst);
                    TurnOutcome::Yielded
                } else {
                    TurnOutcome::Parked(deadline)
                }
            }
            After::Run => crate::run_stop::stop_static(b"UnitLeftWithoutReason"),
        }
    }
}
