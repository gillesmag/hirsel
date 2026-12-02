use super::{
    plan::{HostEnvelope, ReactorChoice},
    *,
};

/// How long an idle worker spins before it parks.
const IDLE_SPIN_NS: u64 = 5_000;

/// Resolve the worker pool count: an explicit `build.workers` count is used
/// as given; zero (omitted) derives `max(1, C - P)` from the CPUs this
/// process may run on when it starts and its `P` pinned foreign lanes.
pub fn resolve_workers(configured: u64, pinned_lanes: usize) -> usize {
    if configured != 0 {
        usize::try_from(configured).expect("configured workers fits usize")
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

// Creating slot pollers publishes the process's network registry. Reserve the
// one pool before that step so a refused second host cannot replace a live one.
fn reserve_pool() -> Result<std::sync::MutexGuard<'static, ()>, String> {
    static START: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let reservation = START
        .try_lock()
        .map_err(|_| "untied pool already starting or installed")?;
    if POOL.get().is_some() {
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
    launch_planned(plan, pollers, run, IDLE_SPIN_NS)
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
) -> Result<(UntiedPlan, Vec<Arc<hirsel_core_net::Poller>>), String> {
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
    let pollers = hirsel_core_net::slot_pollers(w, plan.reactor, here)
        .map_err(|e| format!("untied pollers for {w} workers: {e}"))?;
    let uring = pollers[0].reactor().completes_files();
    if !uring && !plan.reactor.force_epoll {
        plan = derive(ReactorChoice::Readiness)?;
    }
    Ok((plan, pollers))
}

pub fn launch_planned(
    plan: UntiedPlan,
    pollers: Vec<Arc<hirsel_core_net::Poller>>,
    run: &(dyn Fn() -> u8 + Sync),
    spin_ns: u64,
) -> Result<u8, String> {
    launch_with_initial_lane(plan, pollers, run, spin_ns, None)
}

fn launch_with_initial_lane(
    plan: UntiedPlan,
    pollers: Vec<Arc<hirsel_core_net::Poller>>,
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
    pollers: Vec<Arc<hirsel_core_net::Poller>>,
    roots: &[&crate::run_stop::Execution],
    spin_ns: u64,
) -> Result<(), String> {
    with_workers(plan, pollers, roots, spin_ns, || ())
}

fn with_workers<R>(
    plan: UntiedPlan,
    pollers: Vec<Arc<hirsel_core_net::Poller>>,
    roots: &[&crate::run_stop::Execution],
    spin_ns: u64,
    body: impl FnOnce() -> R,
) -> Result<R, String> {
    let (k, w) = (plan.initial_units, plan.workers);
    assert_eq!(roots.len(), k);
    install_pool(new_pool(plan, pollers, spin_ns))?;
    LIVE.store(k, Ordering::SeqCst);
    let p = pool();
    let memory_thread = p
        .memory
        .start(p.plan.memory_stack_bytes)
        .map_err(|error| format!("untied memory thread: {error}"))?;
    let start = (std::sync::Mutex::new(None), std::sync::Condvar::new());
    let output = std::thread::scope(|scope| {
        let (ready, changed) = &start;
        let result = (0..w).try_for_each(|ix| {
            std::thread::Builder::new()
                .name(format!("hirsel-w{ix}"))
                .stack_size(p.plan.worker_stack_bytes)
                .spawn_scoped(scope, move || {
                    let go = changed
                        .wait_while(ready.lock().unwrap(), |go| go.is_none())
                        .unwrap()
                        .unwrap();
                    if go {
                        worker_main(p, ix);
                    }
                })
                .map(drop)
        });
        // Start no program work until every worker exists.
        if result.is_ok() {
            // SAFETY: every required worker and the memory thread have started.
            unsafe { crate::unit::enable_pool() };
            for (i, execution) in roots.iter().enumerate() {
                create_unit(i as u32, execution);
            }
        }
        *ready.lock().unwrap() = Some(result.is_ok());
        changed.notify_all();
        result.map(|()| body())
    })
    .map_err(|error| format!("workers ({w} requested): {error}"))?;
    drop(memory_thread);
    // Every recording block is in its file before the run reports.
    #[cfg(feature = "record")]
    crate::recording::flush();
    if xstats_enabled() {
        report::print(p);
    }
    Ok(output)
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
    pollers: Vec<Arc<hirsel_core_net::Poller>>,
    spin_ns: u64,
) -> Pool {
    let w = plan.workers;
    let uring = pollers[0].reactor().completes_files();
    Pool {
        w,
        work: WorkQueues::new(w),
        plan,
        units: UnitDirectory::new(plan.initial_units, plan.max_units, plan.logical_units_hint),
        helpers: Helpers::default(),
        memory: Memory::new(plan),
        searching: AtomicUsize::new(0),
        idle: Mutex::new(Vec::with_capacity(w)),
        nsleep: AtomicUsize::new(0),
        handed: (0..w).map(|_| AtomicBool::new(false)).collect(),
        uring,
        slots: pollers.into_iter().map(Slot::new).collect(),
        net_used: AtomicBool::new(false),
        stop: AtomicBool::new(false),
        spin_ns,
    }
}
