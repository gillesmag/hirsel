use super::{
    plan::{HostEnvelope, ReactorChoice},
    *,
};

/// How long an idle worker spins before it parks.
const IDLE_SPIN_NS: u64 = 5_000;
static NEXT_GENERATION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

struct Installation;

impl Drop for Installation {
    #[expect(clippy::unwrap_used, reason = "a live pool is taken once")]
    fn drop(&mut self) {
        crate::unit::disable_pool();
        LIVE.store(0, Ordering::SeqCst);
        let pool = POOL
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
            .unwrap();
        pool.pollers.unpublish();
        NEXT_GENERATION.store(pool.units.next_generation(), Ordering::Release);
    }
}

/// Resolve the worker pool count: an explicit `build.workers` count is used
/// as given; zero (omitted) derives `max(1, C - P)` from the CPUs this
/// process may run on when it starts and its `P` pinned foreign lanes.
pub fn resolve_workers(configured: u64, pinned_lanes: usize) -> usize {
    if configured != 0 {
        usize::try_from(configured).unwrap_or(usize::MAX)
    } else {
        crate::host::sys::allowed_cpu_count()
            .saturating_sub(pinned_lanes)
            .max(1)
    }
}

/// Run `run` as `k` root units (a program has one; the reference bench two) on
/// `w` workers; the worst status wins.
pub fn launch(
    k: usize,
    w: usize,
    root_limit: u64,
    stderr_fd: i32,
    run: &(dyn Fn() -> u8 + Sync),
) -> u8 {
    match try_launch(k, w, root_limit, run) {
        Ok(status) => status,
        Err(error) => {
            crate::process::diagnostic(stderr_fd, format!("not started: {error}\n").as_bytes());
            crate::process::NOT_STARTED
        }
    }
}

// Serialize startup, foreign reservations, and retirement of the current pool.
fn reserve_pool() -> Result<std::sync::MutexGuard<'static, ()>, String> {
    static START: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let reservation = START
        .try_lock()
        .map_err(|_| "untied pool already starting or installed")?;
    if installed_pool().is_some() {
        return Err("untied pool already installed".into());
    }
    Ok(reservation)
}

fn try_launch(
    k: usize,
    w: usize,
    root_limit: u64,
    run: &(dyn Fn() -> u8 + Sync),
) -> Result<u8, String> {
    if k == 0 {
        return Err("program launch requires a root Unit".into());
    }
    let _reservation = reserve_pool()?;
    let (plan, pollers) = prepare_pool(k, w, root_limit, None)?;
    launch_with_initial_lane(plan, pollers, run, IDLE_SPIN_NS, None)
}

pub fn launch_foreign(
    configured_workers: u64,
    root_limit: u64,
    stderr_fd: i32,
    foreign: &crate::foreign::Plan<'_>,
    run: impl Fn(&crate::foreign::Run) -> u8 + Sync,
) -> u8 {
    let launch = || {
        let _reservation = reserve_pool()?;
        let w = resolve_workers(configured_workers, foreign.pinned);
        let (plan, pollers) = prepare_pool(1, w, root_limit, Some(foreign))?;
        let foreign = Arc::new(
            foreign
                .start_reserved()
                .map_err(|e| format!("foreign helpers: {e}"))?,
        );
        let root = || {
            // Root cleanup joins its descendants, including spawned units,
            // and releases the remaining native handles before returning.
            let status = run(&foreign);
            foreign.close_initial();
            status
        };
        launch_with_initial_lane(plan, pollers, &root, IDLE_SPIN_NS, Some(&foreign))
    };
    match launch() {
        Ok(status) => status,
        Err(error) => {
            crate::process::diagnostic(stderr_fd, format!("not started: {error}\n").as_bytes());
            crate::process::NOT_STARTED
        }
    }
}

fn prepare_pool(
    k: usize,
    w: usize,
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
        UntiedPlan::with_foreign(k, w, root_limit, host, choice, reservation).map_err(|error| {
            if reservation.threads == 0 {
                error
            } else {
                format!("foreign helpers: {error}")
            }
        })
    };
    let mut plan = derive(choice)?;
    // One poller per worker slot for the descriptors its units register.
    let pollers = hirsel_rt_reactor::slot_pollers(w, plan.reactor, here)
        .map_err(|e| format!("untied pollers for {w} workers: {e}"))?;
    // The process's reactor fell back where the plan funded rings: plan for
    // readiness pollers, carrying the pollers' reason.
    if let hirsel_rt_reactor::Choice::Readiness(why) = pollers.choice()
        && plan.reactor.readiness.is_none()
    {
        plan = derive(ReactorChoice::Readiness(why))?;
    }
    Ok((plan, pollers))
}

pub fn launch_planned(
    plan: UntiedPlan,
    pollers: Arc<hirsel_rt_reactor::SlotPollers>,
    run: &(dyn Fn() -> u8 + Sync),
    spin_ns: u64,
) -> Result<u8, String> {
    let _reservation = reserve_pool()?;
    launch_with_initial_lane(plan, pollers, run, spin_ns, None)
}

fn launch_with_initial_lane(
    plan: UntiedPlan,
    pollers: Arc<hirsel_rt_reactor::SlotPollers>,
    run: &(dyn Fn() -> u8 + Sync),
    spin_ns: u64,
    foreign: Option<&Arc<crate::foreign::Run>>,
) -> Result<u8, String> {
    // SAFETY: launch_executions joins the workers before these roots go out of scope.
    let run: &'static (dyn Fn() -> u8 + Sync) = unsafe { std::mem::transmute(run) };
    let mut execution = crate::run_stop::Execution::for_units(run);
    if let Some(foreign) = foreign {
        let foreign = Arc::clone(foreign);
        execution.bind_lane_wake(move || foreign.close_lanes());
    }
    let roots = vec![&execution; plan.initial_units];
    with_workers(plan, pollers, &roots, spin_ns, || {
        if let Some(foreign) = foreign {
            foreign.serve_initial();
        }
    })?;
    if let Some(stop) = execution.stop() {
        crate::process::uncontained_stop(stop);
    }
    Ok(execution.worst.load(Ordering::Relaxed))
}

pub fn launch_executions(
    plan: UntiedPlan,
    pollers: Arc<hirsel_rt_reactor::SlotPollers>,
    roots: &[&crate::run_stop::Execution],
    spin_ns: u64,
) -> Result<(), String> {
    let _reservation = reserve_pool()?;
    with_workers(plan, pollers, roots, spin_ns, || ())
}

fn with_workers<R>(
    plan: UntiedPlan,
    pollers: Arc<hirsel_rt_reactor::SlotPollers>,
    roots: &[&crate::run_stop::Execution],
    spin_ns: u64,
    body: impl FnOnce() -> R,
) -> Result<R, String> {
    crate::fiber::arm_embedded().map_err(|e| crate::run_stop::Stop::from(e).name().to_owned())?;
    let (k, w) = (plan.initial_units, plan.workers);
    assert_eq!(roots.len(), k);
    install_pool(new_pool(plan, pollers, spin_ns)?)?;
    let _installation = Installation;
    LIVE.store(k, Ordering::SeqCst);
    let p = pool();
    let memory_thread = p
        .memory
        .start(p.plan.memory_stack_bytes)
        .map_err(|error| format!("untied memory thread: {error}"))?;
    let start = (std::sync::Mutex::new(None), std::sync::Condvar::new());
    let p = &*p;
    let output = std::thread::scope(|scope| {
        let prepare = || crate::fiber::Alternate::install().map_err(|s| s.name().to_owned());
        let work = |ix, _alternate| worker_main(p, ix);
        start_workers(
            scope,
            w,
            p.plan.worker_stack_bytes,
            prepare,
            work,
            &start,
            || {
                // SAFETY: every required worker and the memory thread have started.
                unsafe { crate::unit::enable_pool() };
                if crate::wake_phases::enabled() {
                    crate::wake_phases::record_phase(None, "pool_adopted");
                }
                for (i, execution) in roots.iter().enumerate() {
                    create_unit(i as u32, execution);
                }
            },
        )
        .map(|()| body())
    })
    .map_err(|error| format!("workers ({w} requested): {error}"))?;
    p.helpers.shutdown();
    drop(memory_thread);
    // Every recording block is in its file before the run reports.
    #[cfg(feature = "record")]
    crate::recording::flush();
    if xstats_enabled() {
        report::print(p);
    }
    if crate::wake_phases::enabled() {
        crate::wake_phases::flush_all();
    }
    Ok(output)
}

type StartGate = (std::sync::Mutex<Option<bool>>, std::sync::Condvar);

/// Spawn `w` workers in `scope`. Each runs `prepare` and reports; `adopt`
/// runs only once all `w` reported success, and no worker runs `work` before
/// `adopt` returns. A worker that fails or panics before it reports fails the
/// start, and every worker is released on every exit path.
fn start_workers<'scope, P>(
    scope: &'scope std::thread::Scope<'scope, '_>,
    w: usize,
    stack_bytes: usize,
    prepare: impl Fn() -> Result<P, String> + Send + Copy + 'scope,
    work: impl Fn(usize, P) + Send + Copy + 'scope,
    start: &'scope StartGate,
    adopt: impl FnOnce(),
) -> Result<(), String> {
    /// Release every waiting worker, to work only if the start succeeded.
    struct Release<'a>(&'a StartGate, bool);
    impl Drop for Release<'_> {
        fn drop(&mut self) {
            let (ready, changed) = self.0;
            *ready
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(self.1);
            changed.notify_all();
        }
    }
    let mut release = Release(start, false);
    let (ready, changed) = start;
    let (started, workers) = std::sync::mpsc::channel();
    for ix in 0..w {
        let started = started.clone();
        std::thread::Builder::new()
            .name(format!("hirsel-w{ix}"))
            .stack_size(stack_bytes)
            .spawn_scoped(scope, move || {
                let prepared = prepare();
                let _ = started.send(prepared.as_ref().map(|_| ()).map_err(Clone::clone));
                // A worker holds its sender only until it reports, so a peer
                // that dies first ends the count short instead of hanging it.
                drop(started);
                let go = changed
                    .wait_while(
                        ready
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner),
                        |go| go.is_none(),
                    )
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .unwrap_or(false);
                // A released start succeeded only once every worker prepared.
                if go && let Ok(prepared) = prepared {
                    work(ix, prepared);
                }
            })
            .map_err(|error| error.to_string())?;
    }
    drop(started);
    let mut received = 0;
    for report in workers {
        report?;
        received += 1;
    }
    if received != w {
        return Err(format!(
            "{} of {w} workers stopped before starting",
            w - received
        ));
    }
    // Start no program work until every worker exists.
    adopt();
    release.1 = true;
    Ok(())
}

/// An independently supervised pack host owns one untied pool for its lifetime.
/// No host capability is installed in the guest import table.
pub struct HostPool {
    _private: (),
}

impl HostPool {
    pub fn scope<R>(
        workers: usize,
        root_limit: u64,
        serve: impl FnOnce(&Self) -> R,
    ) -> Result<R, String> {
        let _reservation = reserve_pool()?;
        let (plan, pollers) = prepare_pool(0, workers, root_limit, None)?;
        Self::serve(plan, pollers, serve)
    }

    pub fn embedded<R>(
        root_limit: u64,
        foreign: Option<&crate::foreign::Plan<'_>>,
        serve: impl FnOnce(&Self, Option<Arc<crate::foreign::Run>>) -> R,
    ) -> Result<R, String> {
        let _reservation = reserve_pool()?;
        hirsel_rt_reactor::set_embedded_diagnostics();
        let host = HostEnvelope::observe().map_err(|e| e.to_string())?;
        let reservation = foreign
            .map(|plan| plan.reservation(host))
            .transpose()
            .map_err(|e| format!("foreign helpers: {e}"))?
            .unwrap_or_default();
        let plan = UntiedPlan::with_foreign(
            0,
            1,
            root_limit,
            host,
            ReactorChoice::Readiness(hirsel_rt_reactor::Fallback::Planned),
            reservation,
        )?;
        let pollers = hirsel_rt_reactor::slot_readiness_pollers(plan.workers, here)
            .map_err(|e| e.to_string())?;
        let native = foreign
            .map(|plan| plan.start_reserved().map(Arc::new))
            .transpose()
            .map_err(|e| format!("foreign helpers: {e}"))?;
        Self::serve(plan, pollers, |pool| serve(pool, native))
    }

    fn serve<R>(
        plan: UntiedPlan,
        pollers: Arc<hirsel_rt_reactor::SlotPollers>,
        serve: impl FnOnce(&Self) -> R,
    ) -> Result<R, String> {
        with_workers(plan, pollers, &[], IDLE_SPIN_NS, || {
            pool().units.open_admission();
            let host = Self { _private: () };
            serve(&host)
        })
    }
}

impl Drop for HostPool {
    fn drop(&mut self) {
        pool().units.close_admission();
    }
}

pub(super) fn new_pool(
    plan: UntiedPlan,
    pollers: Arc<hirsel_rt_reactor::SlotPollers>,
    spin_ns: u64,
) -> Result<Pool, String> {
    let w = plan.workers;
    let generation =
        u32::try_from(NEXT_GENERATION.load(Ordering::Acquire)).map_err(|_| "UnitIdSpace")?;
    Ok(Pool {
        w,
        work: WorkQueues::new(w),
        plan,
        units: UnitDirectory::new(
            plan.initial_units,
            plan.max_units,
            plan.logical_units_hint,
            generation,
        ),
        helpers: Helpers::default(),
        memory: Arc::new(Memory::try_new(plan).map_err(|s| s.name().to_owned())?),
        searching: AtomicUsize::new(0),
        idle: Mutex::new(Vec::with_capacity(w)),
        nsleep: AtomicUsize::new(0),
        handed: (0..w).map(|_| AtomicBool::new(false)).collect(),
        slots: pollers.iter().cloned().map(Slot::new).collect(),
        pollers,
        net_used: AtomicBool::new(false),
        stop: AtomicBool::new(false),
        spin_ns,
    })
}

pub(super) fn worker_main(p: &Pool, ix: usize) {
    #[cfg(feature = "prof")]
    let _worker_profile = crate::prof::Worker::enter();
    memory::warm_arena();
    run_slot(p, ix);
    if p.slots[ix].poller.drain_files().is_err() {
        std::process::abort();
    }
    report::flush_worker();
    #[cfg(feature = "testing")]
    observe::flush();
}

#[cfg(test)]
#[allow(clippy::panic, reason = "a test fails by panicking")]
mod tests {
    use super::{StartGate, start_workers};
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    /// A worker that panics before it reports fails the start: the
    /// coordinator neither waits forever on the survivors (`w >= 2`) nor
    /// adopts a pool short of workers (`w == 1`), and no worker runs.
    #[test]
    fn a_worker_panicking_before_it_reports_fails_the_start() {
        for w in [2, 4, 1] {
            let (done, outcome) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                let (prepared, adopted, worked) = (
                    AtomicUsize::new(0),
                    AtomicBool::new(false),
                    AtomicBool::new(false),
                );
                let start: StartGate = Default::default();
                let started = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    std::thread::scope(|scope| {
                        let prepare = || {
                            if prepared.fetch_add(1, Ordering::SeqCst) == 0 {
                                panic!("worker setup failed");
                            }
                            Ok(())
                        };
                        let work = |_, ()| worked.store(true, Ordering::SeqCst);
                        start_workers(scope, w, 1 << 20, prepare, work, &start, || {
                            adopted.store(true, Ordering::SeqCst)
                        })
                    })
                }));
                let _ = done.send((
                    started.is_ok_and(|result| result.is_ok()),
                    adopted.into_inner(),
                    worked.into_inner(),
                ));
            });
            let outcome = outcome
                .recv_timeout(std::time::Duration::from_secs(60))
                .unwrap_or_else(|_| panic!("start of {w} workers hung"));
            assert_eq!(outcome, (false, false, false), "{w} workers");
        }
    }
}
