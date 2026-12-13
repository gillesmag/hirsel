//! Fiber entry, stack mount/unmount, checkpoints, TLS transitions and local parking.
use super::*;
use crate::readiness::quiescence::Decision;

/// # Safety
/// Called on the active fiber, with no Rust references held to scheduler/task state.
#[inline(never)]
pub unsafe fn checkpoint() {
    // SAFETY: this passes the same active fiber and pinned state.
    unsafe {
        checkpoint_inner(
            #[cfg(feature = "prof")]
            Reason::None,
        )
    }
}

/// # Safety
/// As for checkpoint, after installing a new step slice.
pub(crate) unsafe fn step_checkpoint() {
    #[cfg(feature = "sim-world")]
    if crate::sim_hooks::is_active() {
        crate::sim_hooks::on_step_slice();
    }
    // SAFETY: this passes the same active fiber and pinned state.
    unsafe {
        checkpoint_inner(
            #[cfg(feature = "prof")]
            Reason::StepSlice,
        )
    }
}

#[inline(always)]
unsafe fn checkpoint_inner(#[cfg(feature = "prof")] reason: Reason) {
    let task = crate::tasks::current_task();
    // SAFETY: saving exactly this fiber; idle and task stacks stay mapped.
    unsafe {
        if !task.is_null() {
            let run = (*task).run;
            (*run).ready_with_reason(
                task,
                #[cfg(feature = "prof")]
                reason,
            );
            switch_to_idle(task);
        }
    }
}

/// Use a specified instant on the next scheduler turn of a single-worker test.
/// # Safety
/// Called at an active fiber's checkpoint in a single-worker test.
#[cfg(feature = "unit-check")]
pub unsafe fn checkpoint_at(now: u64) {
    // SAFETY: the test calls this at an active fiber's checkpoint.
    crate::tasks::clock::with_sample(now, || unsafe { checkpoint() });
}

/// The task's thread-locals before its unit parks and after it resumes, in
/// one call each: both run on the unit's stack between switches.
#[inline(never)]
pub(super) fn leave_task_tls() {
    let task = crate::tasks::current_task();
    // PACK-14: promote any borrowed worker rows into owning continuation pins
    // before the task leaves worker custody.
    // SAFETY: CURRENT pins the outgoing task.
    unsafe { crate::code::promote_worker_borrows(task) };
    #[cfg(feature = "prof")]
    {
        // SAFETY: CURRENT pins the outgoing task.
        unsafe { prof_dispatch(task, false) };
    }
    unsafe { crate::tasks::running::bind_here(ptr::null_mut()) };
}
/// # Safety
/// `task` is the resuming task, pinned by its run.
#[inline(never)]
pub(super) unsafe fn enter_task_tls(task: *mut Task) {
    #[cfg(feature = "prof")]
    // SAFETY: the switch pins the resuming task.
    unsafe {
        prof_dispatch(task, true)
    };
    unsafe { crate::tasks::running::bind_here(task.cast()) };
}

#[cfg(feature = "sim-world")]
pub(crate) fn callback_task_is_null() -> bool {
    CALLBACK_TASK.get().is_null()
}

#[cfg(feature = "sim-world")]
pub(crate) fn leave_task_tls_for_sim() {
    leave_task_tls();
}

/// # Safety
/// `task` is the active task suspended by `leave_task_tls_for_sim` on this stack.
#[cfg(feature = "sim-world")]
pub(crate) unsafe fn resume_task_tls_for_sim(task: *mut Task) {
    // SAFETY: mirrors `stop::resume_parked_guest` after returning from a Unit yield.
    unsafe {
        enter_task_tls(task);
        crate::abi_tasks::task_resume((*task).running.context);
    }
}

/// units_lang: when the running task is the only thing its run could run
/// next (no ready task, timer, socket, sync, cancellation or tape), park its
/// unit right here instead of switching to the scheduler, whose next turn
/// would only park the unit too. Returns false, doing nothing, otherwise.
/// The caller pumps the unit's port and rechecks its condition either way;
/// a pump that readies another task sends the next wait the long way.
/// # Safety
/// The caller holds no commit and pins its condition across the park.
#[expect(clippy::unreachable, reason = "a connection never deadlocks")]
pub unsafe fn park_unit_alone(
    task: *mut Task,
    returnable: bool,
    spin: impl FnOnce() -> bool,
) -> bool {
    #[cfg(feature = "sim-world")]
    if crate::sim_hooks::is_active() {
        return false;
    }
    if task.is_null() || !crate::units::on_unit() || !CALLBACK_TASK.get().is_null() {
        return false;
    }
    // SAFETY: the running task pins its run; only this thread uses it.
    unsafe {
        let run = &mut *(*task).run;
        #[cfg(feature = "record")]
        if run.tape.is_some() || !run.outside_cancels.is_empty() {
            return false;
        }
        if !run.net.is_null()
            || !run.runnable.is_empty()
            || !run.cancels.is_empty()
            || run.timers.deadline().is_some()
            || !run.parked.is_empty()
            || run.readies.outside()
            || run.readies.has_pending()
            || crate::cell::installed()
            || crate::run_stop::is_ended()
        {
            return false;
        }
        if spin() {
            return true;
        }
        // A returnable task's wait gives its stack back, and its Unit's with
        // it: parking here would hold both for the length of the wait.
        if returnable && run.vacates {
            return false;
        }
        // A connection wait is inside the run (FAIL-15): parked here, the unit
        // counts quiet as its scheduler's idle would count it, so the run can
        // still quiesce once a clock is provided after this park.
        let quiet = run.lang_waits();
        if quiet {
            match run.quiet() {
                Decision::Park | Decision::Idle => {}
                Decision::Run => {
                    run.active();
                    return false;
                }
                Decision::Deadlock => unreachable!("a connection wait is never a deadlock"),
            }
        }
        let trim_due = if run.share_heap {
            (*(*task).running.context)
                .existing_heap()
                .and_then(|heap| heap.park_trim())
        } else {
            None
        };
        leave_task_tls();
        crate::funding::Funding::unbind();
        crate::units::park(trim_due);
        if trim_due.is_some()
            && let Some(heap) = (*(*task).running.context).existing_heap()
        {
            heap.finish_park_trim();
        }
        if quiet {
            run.active();
        }
        stop::resume_parked_guest(task);
    }
    true
}

/// # Safety
/// The active task holds the condition's owner alive across suspension. No
/// references to scheduler/task state survive the switch.
pub(crate) unsafe fn park(queue: *mut Waiters, #[cfg(feature = "prof")] wait: (Reason, u64)) {
    // SAFETY: the active task and queue meet the contract.
    unsafe {
        park_for(
            crate::tasks::current_task(),
            queue,
            #[cfg(feature = "prof")]
            wait,
        )
    }
}

/// The deadline source is already resolved in the clock's own domain.
#[derive(Clone, Copy)]
pub(crate) enum ChannelDeadline {
    Host(u64),
    Cell(crate::tasks::channel_clock::ChannelClock, u64),
    /// While replaying, the tape supplies an external deadline's wake.
    #[cfg(feature = "record")]
    Recorded,
}

/// Wait on a channel and an optional deadline. Returns false if the clock
/// reached a local cell deadline before registration.
/// # Safety
/// The running task pins the channel, clock and its wait links throughout.
pub(crate) unsafe fn park_channel(
    queue: *mut Waiters,
    id: u64,
    deadline: ChannelDeadline,
    recorded: bool,
) -> bool {
    // SAFETY: the active task owns its wait state and the channel belongs to
    // this unit. The cell's lock owns its timer links while registered.
    unsafe {
        let task = crate::tasks::current_task();
        let run = (*task).run;
        if let ChannelDeadline::Cell(clock, at) = deadline {
            let token = operation_token() | CHANNEL_TOKEN_TAG;
            let Some(arm) = channel_clock::arm(clock, at, recorded, &(*run).readies, token) else {
                return false;
            };
            (*run).parked.insert(token, (*task).key);
            *Task::timer_storage(task) = WaitTimer::Cell(arm);
        }
        if let ChannelDeadline::Host(at) = deadline {
            (*run).timers.insert(&mut (*run).tasks, (*task).key, at);
        }
        record_event(task, RECEIVE, id, hirsel_core_layout::event::CHANNEL_PARKED);
        #[cfg(feature = "record")]
        if recorded {
            (*task).channel_tape = ChannelTape::Parked;
        }
        #[cfg(feature = "prof")]
        prof_state(task, State::Waiting, Reason::ChannelRecv, id);
        (*task).state = match deadline {
            ChannelDeadline::Cell(..) => State::CellChannelDeadline,
            _ => State::ChannelDeadline,
        };
        Waiters::push(queue, task);
        switch_to_idle(task);
        #[cfg(feature = "record")]
        {
            (*task).channel_tape = ChannelTape::None;
        }
        true
    }
}

#[cfg(feature = "unit-check")]
pub fn channel_deadline_registered() -> bool {
    let task = crate::tasks::current_task();
    // SAFETY: the running task owns its detached timer slot.
    unsafe { Task::armed(task).is_some() }
}

/// The returnable form of `park_for`: register in `queue` the same way, then
/// leave the switch to `start` after the represented frames have returned.
/// The resumed wait reenters its row and continues where this park left off.
/// # Safety
/// As for `park_for`, with a live task that runs a returnable root.
pub(crate) unsafe fn park_returning(
    task: *mut Task,
    queue: *mut Waiters,
    #[cfg(feature = "prof")] wait: (Reason, u64),
) {
    // SAFETY: as park_for.
    unsafe {
        #[cfg(feature = "prof")]
        prof_state(task, State::Waiting, wait.0, wait.1);
        (*task).state = State::Waiting;
        Waiters::push(queue, task);
        give_back(task);
    }
}

/// # Safety
/// As for `park`, with the active task passed by the caller.
pub(crate) unsafe fn park_for(
    task: *mut Task,
    queue: *mut Waiters,
    #[cfg(feature = "prof")] wait: (Reason, u64),
) {
    // SAFETY: the condition was just checked and the queue is pinned.
    unsafe {
        if !task.is_null() {
            #[cfg(feature = "prof")]
            prof_state(task, State::Waiting, wait.0, wait.1);
            (*task).state = State::Waiting;
            Waiters::push(queue, task);
            switch_to_idle(task);
        }
    }
}

/// A represented root resumes from its pinned homes in both live and recorded turns.
pub(crate) fn returnable_waits() -> bool {
    // SAFETY: CURRENT pins the executing task for this check.
    unsafe { crate::tasks::current_task().as_ref() }.is_some_and(|task| task.frame.is_some())
}

/// Record a waking event for the running task and wake `queue`.
/// # Safety
/// The caller holds the condition's owner alive through the event.
pub(crate) unsafe fn event_wake_waiters(kind: u8, object: u64, value: u64, queue: *mut Waiters) {
    let task = crate::tasks::current_task();
    // SAFETY: recording and waking happen before any switch.
    unsafe {
        if !task.is_null() {
            record_event(task, kind, object, value);
            Waiters::wake_all(
                queue,
                #[cfg(feature = "prof")]
                (WakeSource::Task, task, object),
            );
            poll_event(task, kind, value);
        }
    }
}

/// Give a task that returned its stack a fresh one to resume on: its body
/// starts again and its represented frames replay to the parked operation.
/// # Safety
/// The task is runnable, off-CPU and has no stack.
pub(super) unsafe fn mount(task: *mut Task, stack: Stack) {
    // SAFETY: by the contract; the stack is idle.
    unsafe {
        (*task).sp = stack.prepare(start, task.cast(), ptr::null_mut());
        (*task).stack = Some(stack);
        (*(*task).run).mounted += 1;
        (*task).sanitizer.reset();
    }
}
/// Take back the stack of a task that parked in the returnable form.
/// # Safety
/// The task has just switched out of `start` for the last time on this stack.
#[expect(clippy::unwrap_used, reason = "a mounted task has a stack")]
pub(super) unsafe fn unmount(task: *mut Task) -> Stack {
    // SAFETY: by the contract, nothing on the stack is live.
    unsafe {
        (*(*task).run).unmark_warm(task);
        (*task).stackless = false;
        let stack = (*task).stack.take().unwrap();
        (*(*task).run).mounted -= 1;
        #[cfg(any(feature = "unit-check", debug_assertions, feature = "testing"))]
        stack.poison_above((*task).sp);
        (*task).sp = ptr::null_mut();
        (*task).sanitizer.clear();
        stack
    }
}
/// One block of the task's unit heap at zero logical charge, outside the
/// observed retained backing, like the stack the returnable form stands in for.
pub fn zero_block(context: &Context, bytes: usize) -> NonNull<u8> {
    // A zero charge admits nothing, so an injected refusal of real
    // charges never reaches it; the block pins its payer until freed.
    let payer = unsafe { context.current.payer() };
    payer.pin_zero();
    // Like the stack it stands in for, the block is not retained backing;
    // its free, of a block the observer never took, is no event.
    #[cfg(any(feature = "unit-check", feature = "charge-observation"))]
    let stack_like = crate::peak::StackLike::hold();
    let base = block::allocate_guest(context, payer, 0, bytes, 8, block::PLAIN);
    #[cfg(any(feature = "unit-check", feature = "charge-observation"))]
    drop(stack_like);
    base
}
/// A returnable row's result: the delivered `value` with the caller's child
/// word 0, or `parked` with the word 1 when the wait gave the stack back.
/// # Safety
/// `word` is the caller's child word.
#[inline(always)]
pub(crate) unsafe fn returned<T>(word: *mut u64, value: Option<T>, parked: T) -> T {
    // SAFETY: by the contract.
    unsafe { word.write(u64::from(value.is_none())) };
    value.unwrap_or(parked)
}

#[expect(clippy::unwrap_used, reason = "a mounted task has a stack")]
#[cfg_attr(hirsel_runtime_size, optimize(size))]
pub(super) unsafe extern "C" fn start(first: *mut u8, _: *mut u8) -> ! {
    let task = first.cast::<Task>();
    // SAFETY: start owns this fiber. The body cleans its input/temporaries;
    // its result is initialized only on status zero.
    unsafe {
        let (asan, tsan) = (*task).sanitizer.entered();
        crate::worker_fault::set_idle_sanitizer(asan, tsan);
        let context = (*task).running.context;
        // FAIL-17: the limit is committed before the body first runs on this stack.
        stack::commit(&mut *context, (*task).stack.as_ref().unwrap().top());
        loop {
            let input = match &mut (*task).moved {
                Moved::Spawned => (*task).input,
                Moved::Block { block, .. } => block.base.as_ptr(),
                Moved::Consumed { code } => (&raw mut *code).cast(),
            };
            (*task).failed = ((*task).body)(context, (*task).result, input);
            if (*task).stackless {
                // The body returned through its represented frames from a park
                // (`park_returnable`); the dispatcher takes this stack back.
                // A root whose job is dead after a park gives its moved input
                // back now, keeping only the code word its resume glue reads.
                if let Moved::Block {
                    resume: Some(resume),
                    ..
                } = (*task).moved
                {
                    let Moved::Block { block, .. } =
                        std::mem::replace(&mut (*task).moved, Moved::Spawned)
                    else {
                        std::hint::unreachable_unchecked()
                    };
                    let code = block.base.as_ptr().cast::<u64>().read();
                    block.release(&*context);
                    (*task).moved = Moved::Consumed { code };
                    (*task).body = resume;
                }
                switch_to_idle_exit(task);
                std::hint::unreachable_unchecked();
            }
            let Some((moved, body, resume)) = (*task).transfer.take() else {
                break;
            };
            // The body returned through its frames from a transfer site
            // (`hirsel_core_transfer`): nothing reads its record or its input
            // now, and the new body makes its own record at its first call.
            if let Some(record) = (*task).frame.take() {
                record.release(&*context);
            }
            // The spawn input, its job moved out, is kept to the task's end,
            // so its observed backing is freed when it always was.
            let fresh = Moved::Block {
                block: moved,
                resume,
            };
            if let Moved::Block { block, .. } = std::mem::replace(&mut (*task).moved, fresh) {
                block.release(&*context);
            }
            (*task).body = body;
        }
        if let Some(record) = (*task).frame.take() {
            record.release(&*context);
        }
        if let Moved::Block { block, .. } = std::mem::replace(&mut (*task).moved, Moved::Spawned) {
            block.release(&*context);
        }
        crate::foreign::contained::end_task(context);
        crate::steps::end(&mut *context);
        if let Some(record) = &(*task).record {
            record.handover(context);
        }
        before_commit();
        record_event(task, END, (*task).running.id, (*task).failed as u64);
        #[cfg(feature = "prof")]
        prof_state(task, State::Ended, Reason::None, 0);
        (*task).state = State::Ended;
        Task::wake_joiners(task);
        switch_to_idle_exit(task);
        std::hint::unreachable_unchecked();
    }
}
