//! Generation-end wakeup and host-resource teardown for `tasks.rs` (EMB-3).
use super::{Body, ChildTask, Scheduler, SchedulerProvider, State, Task};
use hirsel_rt_kernel::{
    Context,
    run_stop::{EndReason, Stop},
};

/// Execute a root on the same guarded stack discipline as its children.
/// # Safety
/// Context/body/argument/destination remain pinned and task-owned until completion.
pub unsafe fn run_root(
    context: *mut Context,
    body: Body,
    argument: *mut u8,
    destination: *mut u8,
    input_bytes: usize,
    result_bytes: usize,
    provider: SchedulerProvider,
) -> u8 {
    // SAFETY: the caller pins all root operands for the run.
    match unsafe {
        run_root_contained(
            context,
            body,
            argument,
            destination,
            input_bytes,
            result_bytes,
            provider,
        )
    } {
        Ok(failed) => failed,
        Err(EndReason::RunStop(stop)) => hirsel_rt_kernel::run_stop::raise(stop),
        Err(EndReason::HostStop) => 0,
    }
}

/// # Safety
/// As for [`run_root`].
pub(crate) unsafe fn run_root_contained(
    context: *mut Context,
    body: Body,
    argument: *mut u8,
    destination: *mut u8,
    input_bytes: usize,
    result_bytes: usize,
    provider: SchedulerProvider,
) -> Result<u8, EndReason> {
    // SAFETY: the caller pins all root operands for the run.
    unsafe {
        run_root_with_unit_contained(
            context,
            body,
            argument,
            destination,
            input_bytes,
            result_bytes,
            provider,
            None,
            Default::default(),
            #[cfg(feature = "record")]
            None,
        )
    }
}

/// The tape group a helper's root task records in, when its spawner records.
#[cfg(feature = "record")]
pub(crate) type UnitGroup = Option<super::Group>;
#[cfg(not(feature = "record"))]
pub(crate) type UnitGroup = ();

#[allow(clippy::too_many_arguments)]
pub(crate) unsafe fn run_root_with_unit_contained(
    context: *mut Context,
    body: Body,
    argument: *mut u8,
    destination: *mut u8,
    input_bytes: usize,
    result_bytes: usize,
    provider: SchedulerProvider,
    unit: Option<&mut crate::units_lang::LangUnit>,
    group: UnitGroup,
    #[cfg(feature = "record")] after_dispatch: Option<&mut dyn FnMut(u8) -> u8>,
) -> Result<u8, hirsel_rt_kernel::run_stop::EndReason> {
    let _children = crate::units::running().is_none().then(UnitThreads::enter);
    // SAFETY: forwarded caller contract.
    let ended = unsafe {
        super::run_root_scheduler(
            context,
            body,
            argument,
            destination,
            input_bytes,
            result_bytes,
            provider,
            unit,
            group,
        )
    };
    // FAIL-17: the root task's stack is gone; code the run's teardown runs on
    // this context, on another stack, is refused nothing.
    // SAFETY: the caller pins the context through the run.
    unsafe {
        (*context).stack_limit = 0;
        (*context).stack_floor = 0;
    }
    #[cfg(feature = "record")]
    if let Some(finish) = after_dispatch {
        // The launcher collects verdicts before joining tied helper threads.
        // A diverged helper publishes its verdict and then stays parked.
        return ended.map(finish);
    }
    ended
}

type Worker = std::thread::JoinHandle<()>;

struct Children {
    workers: hirsel_rt_kernel::installed::Installed<Vec<Worker>>,
    join: fn(&mut Vec<Worker>),
}

thread_local! {
    static UNIT_THREADS: std::cell::RefCell<Option<Children>> = const { std::cell::RefCell::new(None) };
}

/// Dedicated Unit workers inherit their parent's execution. A scheduler joins
/// its own children before returning the configuration and foreign-call state.
pub(super) struct UnitThreads(Option<Children>);

impl UnitThreads {
    pub(super) fn enter() -> Self {
        Self(UNIT_THREADS.take())
    }
}

impl Drop for UnitThreads {
    fn drop(&mut self) {
        let children = UNIT_THREADS.replace(std::mem::take(&mut self.0));
        if let Some(mut children) = children {
            (children.join)(&mut children.workers);
        }
    }
}

pub(crate) fn spawn_unit_thread(job: crate::units::Job) {
    let generation = crate::run_stop::current_execution();
    let handle = std::thread::Builder::new()
        .name("hirsel-unit".into())
        .spawn(move || {
            // SAFETY: the parent scheduler joins this worker before its execution leaves.
            let _scope = generation.map(|g| unsafe { crate::run_stop::ExecutionScope::enter(g) });
            // A thread's own run never leaves its dispatcher on a park.
            let _ = job.turn();
        })
        .unwrap_or_else(|_| hirsel_rt_kernel::run_stop::raise(Stop::from_static(b"HostThreads")));
    UNIT_THREADS.with_borrow_mut(|threads| {
        let children = threads.get_or_insert_with(|| Children {
            workers: hirsel_rt_kernel::installed::Installed::new(Vec::new()),
            join: |workers| join_workers(workers.drain(..)),
        });
        join_workers(children.workers.extract_if(.., |child| child.is_finished()));
        children.workers.push(handle);
    });
}

fn join_workers(workers: impl Iterator<Item = Worker>) {
    for worker in workers {
        if worker.join().is_err() {
            hirsel_rt_kernel::run_stop::record(Stop::from_static(b"WorkerPanic"));
        }
    }
}

/// Run non-suspending OS code off the language fiber.
/// # Safety
/// Operation does not suspend/re-enter Hirsel; state/request stay pinned.
pub(crate) unsafe fn host_operation(
    state: *mut u8,
    request: *mut hirsel_rt_kernel::provider::Request,
    operation: unsafe extern "C" fn(
        *mut u8,
        *mut hirsel_rt_kernel::provider::Request,
    ) -> hirsel_rt_kernel::provider::Outcome,
) -> hirsel_rt_kernel::provider::Outcome {
    // SAFETY: the provider's operands remain live and its callback cannot suspend.
    unsafe {
        on_host_stack(
            false,
            #[cfg(feature = "prof")]
            (*request).site,
            || operation(state, request),
        )
    }
}

/// # Safety
/// The callback cannot re-enter the scheduler, suspend or unwind across its
/// host-stack frame. All borrowed operands stay live until the call returns.
pub(crate) unsafe fn on_host_stack<T>(
    require_stack: bool,
    #[cfg(feature = "prof")] site: u64,
    call: impl FnOnce() -> T,
) -> T {
    let task = crate::tasks::current_task();
    if task.is_null() {
        #[cfg(feature = "prof")]
        let _interval = crate::prof::HostInterval::begin(super::prof_current_task(), site);
        if !require_stack {
            return call();
        }
        hirsel_rt_kernel::fiber::arm();
        // SAFETY: this fresh stack belongs to this call alone.
        return unsafe { hirsel_rt_kernel::fiber::Stack::new().call(call) };
    }
    if let Err(stop) =
        hirsel_rt_kernel::worker_fault::room(hirsel_rt_kernel::worker_fault::RUNTIME_ROOM)
    {
        hirsel_rt_kernel::run_stop::raise(stop);
    }
    // SAFETY: the current task pins the worker's stock and no other task can
    // take this stack until the synchronous call returns.
    unsafe {
        let stock = &raw mut (*(*task).run).stacks;
        let host = (*stock).take();
        #[cfg(feature = "prof")]
        let interval = crate::prof::HostInterval::begin(super::prof_current_task(), site);
        let result = host.call(call);
        #[cfg(feature = "prof")]
        drop(interval);
        (*stock).recycle(host);
        if hirsel_rt_kernel::run_stop::is_ended() {
            hirsel_rt_kernel::run_stop::leave_on_ended();
        }
        result
    }
}

/// Wake this execution’s registered waiters so its workers observe
/// generation end immediately without waiting for timers or network I/O.
/// Drop every stack held by tasks and stock in an ended scheduler without
/// trimming or recycling any stack (every mapping is unmapped whole via
/// `munmap`, including retired stacks).
///
/// # Safety
/// The dispatcher has exited and no task of `run` is running.
pub(super) unsafe fn teardown_ended(run: &mut Scheduler, root: *mut Task) -> EndReason {
    if let Some(execution) = crate::run_stop::current_execution() {
        execution.generation.end.notify();
    }
    // SAFETY: exclusive ownership after dispatch_serial exited.
    unsafe {
        let mut waiting = run.tasks.first_task();
        while !waiting.is_null() {
            if (*Task::continuation(waiting)).waiting_on.is_null() {
                run.disarm(waiting);
            } else {
                super::Waiters::remove(waiting);
            }
            waiting = Task::older_task(waiting);
        }
        let mut task = run.tasks.first_task();
        while !task.is_null() {
            let next = Task::older_task(task);
            // Drop each task's stack whole (munmap) without trimming/recycling.
            drop((*task).stack.take());
            if task != root {
                if (*task).state != State::Ended {
                    (*task).state = State::Ended;
                }
                // Release child task heap context/records without running Hirsel cleanup.
                let storage_layout = (*task).storage_layout;
                std::ptr::drop_in_place(task.cast::<ChildTask>());
                if storage_layout.size() != 0 {
                    crate::backing_observation::observe!(free, task.cast(), storage_layout.size());
                    std::alloc::dealloc(task.cast(), storage_layout);
                }
            }
            task = next;
        }
    }
    run.stacks.clear_all();
    crate::run_stop::current_execution()
        .and_then(|g| g.end_reason())
        .unwrap_or(EndReason::HostStop)
}

#[inline(always)]
pub(super) fn record_static(name: &'static [u8]) {
    hirsel_rt_kernel::run_stop::record(Stop::from_static(name))
}

/// Rebind the direct guest wait on whichever worker picked it up.
/// # Safety
/// The Unit owns the task and resumed on its live stack.
pub(super) unsafe fn resume_parked_guest(task: *mut Task) {
    unsafe {
        let run = &*(*task).run;
        run.readies.posted.begin_port_drain();
        super::enter_task_tls(task);
        crate::abi_tasks::task_resume((*task).running.context);
        if hirsel_rt_kernel::run_stop::is_ended() {
            // A refusal or peer stop woke this Unit. The dispatcher owns
            // teardown; a guest retry could park on a condition nobody will settle.
            switch_to_idle_exit(task);
            std::hint::unreachable_unchecked();
        }
    }
}

pub(super) unsafe fn switch_to_idle(task: *mut Task) {
    // SAFETY: the running task is pinned here; only its run's dispatcher owns the idle stack.
    unsafe {
        // MEM-30: a fiber off the CPU holds no step credit; it draws again at
        // its next charged step.
        crate::steps::suspend(&mut *(*task).running.context);
        let (asan, tsan) = (*task)
            .sanitizer
            .switch_out(&raw mut (*task).sp, (*(*task).run).idle);
        hirsel_rt_kernel::worker_fault::set_idle_sanitizer(asan, tsan);
    }
}

pub(super) unsafe fn switch_to_idle_exit(task: *mut Task) {
    // SAFETY: terminal exit from this task stack; it will not be resumed.
    unsafe {
        crate::steps::suspend(&mut *(*task).running.context);
        (*task)
            .sanitizer
            .switch_exit(&raw mut (*task).sp, (*(*task).run).idle);
    }
}

pub(super) unsafe fn switch_to_task(task: *mut Task, idle: *mut *mut u8) {
    // SAFETY: task stack is mounted and pinned while the dispatcher switches in.
    unsafe {
        let task_stack = (*task).stack.as_ref().unwrap();
        hirsel_rt_kernel::fiber::guard(task_stack.bounds());
        (*task)
            .sanitizer
            .switch_in(idle, (*task).sp, task_stack.sanitizer_bounds());
    }
}

pub(super) unsafe fn recycle_ended(run: *mut Scheduler, task: *mut Task) {
    // SAFETY: task has exited its stack and returned to the idle dispatcher.
    unsafe {
        (*task).sanitizer.clear();
        (*run).unmark_warm(task);
        (*run).mounted -= 1;
        (*run).stacks.recycle((*task).stack.take().unwrap());
    }
}

/// Return the root heap's empty size-class spares, detached pages and surplus stacks.
///
/// # Safety
/// The idle dispatcher has exclusive custody of the pinned root and its heap.
pub(super) unsafe fn release_idle(run: &mut Scheduler, root: *mut Task) {
    // SAFETY: the root context stays live and no task runs during idle release.
    unsafe {
        if let Some(heap) = (*(*root).running.context).existing_heap() {
            heap.release_spares();
        }
    }
    hirsel_rt_kernel::task_heap::purge();
    run.stacks.release();
}

impl Scheduler {
    /// # Safety
    /// The idle dispatcher has exclusive custody of the pinned root and its heap.
    pub(super) unsafe fn release_net_idle(&mut self, root: *mut Task) {
        // SAFETY: this is the dispatcher's idle release.
        unsafe { release_idle(self, root) };
        self.stacks.cool_kept();
        self.cool_warm();
    }
}
