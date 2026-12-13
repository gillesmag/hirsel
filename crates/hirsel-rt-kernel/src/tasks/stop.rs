//! Generation-end wakeup and host-resource teardown for `tasks.rs` (EMB-3).
use super::{Body, ChildTask, Scheduler, SchedulerProvider, State, Task};
use crate::{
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
        Err(EndReason::RunStop(stop)) => {
            #[cfg(feature = "sim-world")]
            if crate::sim_hooks::is_active() {
                crate::run_stop::record(stop);
                return 0;
            }
            crate::run_stop::raise(stop)
        }
        Err(EndReason::HostStop) => 0,
    }
}

/// # Safety
/// As for [`run_root`].
pub unsafe fn run_root_contained(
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
pub type UnitGroup = Option<super::Group>;
#[cfg(not(feature = "record"))]
pub type UnitGroup = ();

/// # Safety
/// As for `run_root`.
#[allow(clippy::too_many_arguments)]
#[cfg_attr(hirsel_runtime_size, optimize(size))]
pub unsafe fn run_root_with_unit_contained(
    context: *mut Context,
    body: Body,
    argument: *mut u8,
    destination: *mut u8,
    input_bytes: usize,
    result_bytes: usize,
    provider: SchedulerProvider,
    unit: Option<&mut crate::units_lang::LangUnit>,
    group: UnitGroup,
    #[cfg(feature = "record")] after_dispatch: Option<&mut dyn FnMut(u8, u64) -> u8>,
) -> Result<u8, crate::run_stop::EndReason> {
    #[cfg(feature = "record")]
    let mut charge = 0;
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
            #[cfg(feature = "record")]
            &mut charge,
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
        return ended.map(|failed| finish(failed, charge));
    }
    ended
}

/// Run non-suspending OS code off the language fiber.
/// # Safety
/// Operation does not suspend/re-enter Hirsel; state/request stay pinned.
pub unsafe fn host_operation(
    state: *mut u8,
    request: *mut crate::provider::Request,
    operation: unsafe extern "C" fn(
        *mut u8,
        *mut crate::provider::Request,
    ) -> crate::provider::Outcome,
) -> crate::provider::Outcome {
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
pub unsafe fn on_host_stack<T>(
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
        crate::fiber::arm();
        // SAFETY: this fresh stack belongs to this call alone.
        return unsafe { crate::fiber::Stack::new().call(call) };
    }
    if let Err(stop) = crate::worker_fault::room(crate::worker_fault::RUNTIME_ROOM) {
        crate::run_stop::raise(stop);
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
        if crate::run_stop::is_ended() {
            crate::run_stop::leave_on_ended();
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
#[cfg_attr(hirsel_runtime_size, optimize(size))]
pub(super) unsafe fn teardown_ended(run: &mut Scheduler, root: *mut Task) -> EndReason {
    crate::units::hooks::abandon_charged_call();
    let execution = crate::run_stop::current_execution();
    // SAFETY: the stopped scheduler still owns its root and its caller's context.
    let foreign = unsafe {
        (*(*root).running.context)
            .foreign
            .cast::<crate::foreign::Run>()
            .as_ref()
    };
    if let Some(foreign) = foreign {
        (foreign.stop)(foreign, execution);
    }
    if let Some(execution) = execution {
        execution.generation.end.notify();
    }
    // SAFETY: exclusive ownership after dispatch_serial exited.
    unsafe {
        // A served call's request is on its caller's stack: settle every one
        // before any stack goes, the root's included (FAIL-17).
        let mut calling = run.tasks.first_task();
        while !calling.is_null() {
            super::provider_op::settle_served_at_end(calling);
            // No stack may go before every borrowed engine operation is disposed.
            if (*calling).state != State::Ended {
                crate::foreign::contained::abort((*calling).running.context);
            }
            calling = Task::older_task(calling);
        }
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
    execution
        .and_then(|g| g.end_reason())
        .unwrap_or(EndReason::HostStop)
}

#[inline(always)]
pub(super) fn record_static(name: &'static [u8]) {
    crate::run_stop::record(Stop::from_static(name))
}

/// Rebind the direct guest wait on whichever worker picked it up.
/// # Safety
/// The Unit owns the task and resumed on its live stack.
pub(super) unsafe fn resume_parked_guest(task: *mut Task) {
    unsafe {
        let run = &*(*task).run;
        run.readies.begin_port_drain();
        super::enter_task_tls(task);
        crate::abi_tasks::task_resume((*task).running.context);
        if crate::run_stop::is_ended() {
            // A refusal or peer stop woke this Unit. The dispatcher owns
            // teardown; a guest retry could park on a condition nobody will settle.
            switch_to_idle_exit(task);
            std::hint::unreachable_unchecked();
        }
    }
}

/// # Safety
/// `task` is the running task, on its own stack, and its run's dispatcher owns the idle stack it
/// switches to.
pub unsafe fn switch_to_idle(task: *mut Task) {
    // SAFETY: the running task is pinned here; only its run's dispatcher owns the idle stack.
    unsafe {
        // MEM-30: a fiber off the CPU holds no step credit; it draws again at
        // its next charged step.
        crate::steps::suspend(&mut *(*task).running.context);
        let (asan, tsan) = (*task)
            .sanitizer
            .switch_out(&raw mut (*task).sp, (*(*task).run).idle);
        crate::worker_fault::set_idle_sanitizer(asan, tsan);
    }
}

/// # Safety
/// As for `switch_to_idle`. The task's stack is never resumed.
pub unsafe fn switch_to_idle_exit(task: *mut Task) {
    // SAFETY: terminal exit from this task stack; it will not be resumed.
    unsafe {
        crate::steps::suspend(&mut *(*task).running.context);
        (*task)
            .sanitizer
            .switch_exit(&raw mut (*task).sp, (*(*task).run).idle);
    }
}

/// # Safety
/// Called on the idle dispatcher's stack. `task` is mounted, with its stack pinned and its saved
/// `sp`; `idle` receives the dispatcher's stack pointer.
#[expect(clippy::unwrap_used, reason = "a mounted task has a stack")]
pub unsafe fn switch_to_task(task: *mut Task, idle: *mut *mut u8) {
    // SAFETY: task stack is mounted and pinned while the dispatcher switches in.
    unsafe {
        let task_stack = (*task).stack.as_ref().unwrap();
        crate::fiber::guard(task_stack.bounds());
        (*task)
            .sanitizer
            .switch_in(idle, (*task).sp, task_stack.sanitizer_bounds());
    }
}

/// # Safety
/// `run` is `task`'s scheduler. `task` has exited its stack, returned to the idle dispatcher and
/// still holds its mounted stack.
#[expect(clippy::unwrap_used, reason = "a mounted task has a stack")]
pub unsafe fn recycle_ended(run: *mut Scheduler, task: *mut Task) {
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
#[cfg_attr(hirsel_runtime_size, optimize(size))]
pub unsafe fn release_idle(run: &mut Scheduler, root: *mut Task) {
    // SAFETY: the root context stays live and no task runs during idle release.
    unsafe {
        if let Some(heap) = (*(*root).running.context).existing_heap() {
            heap.release_spares();
        }
    }
    crate::task_heap::purge();
    run.stacks.release();
}

/// # Safety
/// The idle serial dispatcher has exclusive custody of the root and its heap.
pub(super) unsafe fn trim_run_heap(root: *mut Task) {
    // SAFETY: the run pins the root context, and this dispatcher has custody.
    unsafe {
        if let Some(heap) = (*(*root).running.context).existing_heap()
            && heap.pending()
        {
            heap.trim();
        }
    }
}

/// Reserve pending discardable bytes under the process-wide cap or trim now.
/// Under `sim-world`, trims immediately so no wall-clock timer perturbs DST.
/// # Safety
/// The idle serial dispatcher has exclusive custody of the root and its heap.
pub(super) unsafe fn prepare_park_trim(root: *mut Task) -> Option<u64> {
    #[cfg(feature = "sim-world")]
    if crate::sim_hooks::is_active() {
        // SAFETY: forwarded caller contract.
        unsafe { trim_run_heap(root) };
        return None;
    }
    // SAFETY: the run pins the root context, and this dispatcher has custody.
    unsafe {
        (*(*root).running.context)
            .existing_heap()
            .and_then(|heap| heap.park_trim())
    }
}

/// Complete a deferred park-time trim on wake (trim on expiry, else release).
/// # Safety
/// The serial dispatcher has exclusive custody of the root and its heap.
pub(super) unsafe fn finish_park_trim(root: *mut Task) {
    // SAFETY: the run pins the root context, and this dispatcher has custody.
    unsafe {
        if let Some(heap) = (*(*root).running.context).existing_heap() {
            heap.finish_park_trim();
        }
    }
}

/// Fold any deferred-trim deadline into a vacating turn's park deadline.
/// # Safety
/// The idle serial dispatcher has exclusive custody of the root and its heap.
pub(super) unsafe fn park_vacate_deadline(
    root: *mut Task,
    deadline: Option<u64>,
    share_heap: bool,
) -> Option<u64> {
    if !share_heap {
        return deadline;
    }
    // SAFETY: forwarded caller contract.
    let trim_due = unsafe { prepare_park_trim(root) };
    match (deadline, trim_due) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
    }
}

impl Scheduler {
    /// Give a stackful Unit's heap the park-time trim grace period.
    ///
    /// # Safety
    /// The idle dispatcher has exclusive custody of the pinned root and its heap.
    pub(super) unsafe fn park_unit(&mut self, root: *mut Task, deadline: Option<u64>) {
        #[cfg(feature = "sim-world")]
        if crate::sim_hooks::is_active() {
            if self.share_heap {
                // SAFETY: caller grants exclusive custody of root and its heap.
                unsafe { trim_run_heap(root) };
            }
            crate::units::park(deadline);
            return;
        }
        // SAFETY: caller grants exclusive custody of root and its heap.
        let trim_due = if self.share_heap {
            unsafe { prepare_park_trim(root) }
        } else {
            None
        };
        let park_deadline = trim_due.into_iter().chain(deadline).min();
        crate::units::park(park_deadline);
        if trim_due.is_some() {
            // SAFETY: caller grants exclusive custody of root and its heap.
            unsafe { finish_park_trim(root) };
        }
    }

    /// # Safety
    /// The idle dispatcher has exclusive custody of the pinned root and its heap.
    #[cfg_attr(hirsel_runtime_size, optimize(size))]
    pub(super) unsafe fn release_net_idle(&mut self, root: *mut Task) {
        // SAFETY: this is the dispatcher's idle release.
        unsafe { release_idle(self, root) };
        self.stacks.cool_kept();
    }
}
