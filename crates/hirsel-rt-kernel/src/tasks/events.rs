//! Event recording, poll-turn throttling, replay commit boundaries and profiling helpers.
use super::*;

/// Replay dispatches before the first read or mutation of shared state.
#[inline(always)]
pub fn before_commit() {
    #[cfg(feature = "record")]
    replay_boundary(ReplayBoundary::Commit);
}

/// `before_commit` with the task already resolved by the operation entry.
#[inline(always)]
pub(crate) fn before_commit_for(_task: *mut Task) {
    #[cfg(feature = "record")]
    replay_boundary_for(_task, ReplayBoundary::Commit);
}

/// Only a provider entry can reach a taped WAIT without first committing.
/// Inline: a task that is not replaying pays one field read for the boundary.
#[inline(always)]
pub fn before_provider_entry() {
    #[cfg(feature = "record")]
    replay_boundary(ReplayBoundary::Provider);
}

/// A provider entry that can park a local port without committing an event.
#[cfg(feature = "record")]
#[inline(always)]
pub fn before_port_next_entry(provider: &crate::provider::Provider) {
    replay_boundary(ReplayBoundary::PortNext(provider));
}

/// `event` for a caller already inside its commit.
#[inline(always)]
pub(crate) fn event_committed(kind: u8, object: u64, value: u64) {
    let task = crate::tasks::current_task();
    if !task.is_null() {
        // SAFETY: the running task pins its scheduler; the caller holds the token.
        unsafe {
            record_event(task, kind, object, value);
            poll_event(task, kind, value);
        }
    }
}

/// Record only semantic identifiers, never native addresses. Arc IDs are assigned
/// by their event stream; zero denotes the operation's implicit current object.
#[inline(always)]
pub fn event(kind: u8, object: u64, value: u64) {
    let task_pointer = crate::tasks::current_task();
    if task_pointer.is_null() {
        return;
    }
    // SAFETY: current pins its scheduler; callback cannot suspend or re-enter.
    unsafe { event_for(task_pointer, kind, object, value) }
}
/// # Safety
/// Task is the running task, so it pins its scheduler and sink.
#[inline(always)]
unsafe fn event_for(task_pointer: *mut Task, kind: u8, object: u64, value: u64) {
    // SAFETY: the running task pins the scheduler through both operations.
    unsafe {
        record_event(task_pointer, kind, object, value);
        if !matches!(kind, LATEST_READ | LATEST_PUBLISH) {
            poll_event(task_pointer, kind, value);
        }
    }
}

#[inline(always)]
pub(super) unsafe fn record_event(task_pointer: *mut Task, kind: u8, object: u64, value: u64) {
    // SAFETY: current pins its scheduler; callback cannot suspend or re-enter.
    unsafe {
        // The event commit's mailbox drain: a take-point position (kind 0).
        #[cfg(feature = "record")]
        crate::recording::group::Group::reach((*task_pointer).running.group);
        (*(*task_pointer).running.context).current.drain();
        record_folded(task_pointer, kind, object, value);
    }
}

/// Record an event whose owner has no pending credit to fold.
#[inline(always)]
unsafe fn record_folded(task_pointer: *mut Task, kind: u8, object: u64, value: u64) {
    // SAFETY: the token holder pins the task's scheduler; callback cannot suspend.
    unsafe {
        let task = NonNull::new_unchecked(task_pointer).as_ref();
        let run = NonNull::new_unchecked(task.run).as_ref();
        if let Some(event) = run.provider.event {
            event(
                run.provider.state,
                Event {
                    kind,
                    task: task.running.id,
                    object,
                    value,
                },
            );
        }
        #[cfg(feature = "record")]
        {
            let opens_pair = matches!(kind, LATEST_READ | LATEST_PUBLISH);
            let was_pair = task.running.latest_pair;
            if let Some(group) = task.running.group {
                if was_pair
                    && task.running.replay
                    && !matches!(
                        group.turn(),
                        crate::recording::group::Turn::Fifo
                            | crate::recording::group::Turn::Event(Some(_))
                    )
                {
                    group.fail();
                }
                group.event(|| live_index(task_pointer, group), kind == END);
            }
            if (*task_pointer).running.latest_pair != opens_pair {
                (*task_pointer).running.latest_pair = opens_pair;
                (*task_pointer).running.arc_hooks =
                    (*(*task_pointer).run).arc_hooks(&*task_pointer);
            }
        }
    }
}
/// Publish the accounting change before a scheduler poll can switch tasks.
pub(crate) fn record_refund(owner: u64, bytes: u64) {
    let task = crate::tasks::current_task();
    if !task.is_null() {
        // SAFETY: the running task pins the scheduler. Recording cannot switch.
        unsafe { record_event(task, REFUND, owner, bytes) };
    }
}

/// # Safety
/// `task` is null or the currently executing `Task` pointer.
#[inline(always)]
pub(crate) unsafe fn record_refund_with_task(task: *mut (), owner: u64, bytes: u64) {
    let task: *mut Task = if task.is_null() {
        crate::tasks::current_task()
    } else {
        task.cast()
    };
    if !task.is_null() {
        // SAFETY: the running task pins the scheduler. Recording cannot switch.
        unsafe { record_event(task, REFUND, owner, bytes) };
    }
}

pub(crate) fn poll_after_refund() {
    let task = crate::tasks::current_task();
    if !task.is_null() {
        // SAFETY: the running task pins its scheduler; the refund is published.
        unsafe { poll_event_nonpoll(task) };
    }
}

/// # Safety
/// `task` is null or the currently executing `Task` pointer.
#[inline(always)]
pub(crate) unsafe fn poll_after_refund_with_task(task: *mut ()) {
    let task: *mut Task = if task.is_null() {
        crate::tasks::current_task()
    } else {
        task.cast()
    };
    if !task.is_null() {
        // SAFETY: the running task pins its scheduler; the refund is published.
        unsafe { poll_event_nonpoll(task) };
    }
}

/// Fused `LATEST_READ` + `ARC_SHARE` fast path for `hirsel_core_latest_read`:
/// avoids duplicate `current_task()` TLS lookups, duplicate `current.drain()`,
/// and redundant `is_poll` checks while preserving exact event ordering under
/// recording and provider hooks.
/// # Safety
/// The caller holds a live `Latest` handle pinning `node` through this share.
#[inline(always)]
pub(crate) unsafe fn latest_read_and_share(id: u64, node: NonNull<u8>) {
    let task = crate::tasks::current_task();
    if task.is_null() {
        // SAFETY: a live holder keeps the initialized count word alive.
        unsafe {
            let count = &mut *node.cast::<u64>().as_ptr();
            *count = count
                .checked_add(1)
                .unwrap_or_else(|| crate::run_stop::stop_static(b"CountOverflow"));
        }
        return;
    }
    // SAFETY: `task` is the running task, pinning its context and scheduler.
    unsafe {
        #[cfg(feature = "record")]
        {
            record_event(task, LATEST_READ, id, 0);
            let count = &mut *node.cast::<u64>().as_ptr();
            *count = count
                .checked_add(1)
                .unwrap_or_else(|| crate::run_stop::stop_static(b"CountOverflow"));
            record_event(task, ARC_SHARE, 0, *count);
            poll_event_nonpoll(task);
        }
        #[cfg(not(feature = "record"))]
        {
            (*(*task).running.context).current.drain();
            let run = NonNull::new_unchecked((*task).run).as_ref();
            let count = &mut *node.cast::<u64>().as_ptr();
            let next = count
                .checked_add(1)
                .unwrap_or_else(|| crate::run_stop::stop_static(b"CountOverflow"));
            if let Some(event) = run.provider.event {
                event(
                    run.provider.state,
                    Event {
                        kind: LATEST_READ,
                        task: (*task).running.id,
                        object: id,
                        value: 0,
                    },
                );
                *count = next;
                event(
                    run.provider.state,
                    Event {
                        kind: ARC_SHARE,
                        task: (*task).running.id,
                        object: 0,
                        value: next,
                    },
                );
            } else {
                *count = next;
            }
            poll_event_nonpoll(task);
        }
    }
}

/// Complete a recorded inline operation without consulting task TLS.
/// # Safety
/// Context's immutable event word is nonzero and pins its current Task/run.
#[inline(always)]
/// Whether an inline Arc count event has nothing to fold or record: no tape,
/// sink, test schedule, open LATEST pair or pending credit. Such an event needs no token; any other goes through `event_in`.
/// # Safety
/// `context` is the running task's, with a nonzero event word.
pub unsafe fn arc_unobserved(context: *const Context) -> bool {
    // SAFETY: the event word pins the running task and its scheduler. The
    // task alone writes its tape and pair state while it runs.
    unsafe {
        let task = &*((*context).events as *const Task);
        !task.running.arc_runtime && !task.running.arc_hooks && !(*context).current.pending()
    }
}
/// # Safety
/// `context` is the running task's, and its `events` word is that task.
pub unsafe fn event_in(context: *const Context, kind: u8, object: u64, value: u64) {
    // SAFETY: the emitted gate proves the word is this running task.
    unsafe { event_for((*context).events as *mut Task, kind, object, value) }
}
/// The net/readiness portion of [`poll_event`], for events statically known
/// not to belong to the poll family (such as `REFUND` and `ARC_SHARE`).
#[inline(always)]
pub(super) unsafe fn poll_event_nonpoll(task: *mut Task) {
    // SAFETY: this synchronous poll only queues tokens, never invokes task callbacks.
    unsafe {
        let run = (*task).run;
        // A serial task on a FIFO tape is never preempted for readiness: the
        // tape records where an input arrives, not whether the running task
        // was still runnable then, so readiness is taken only where the task
        // leaves the processor by its own logic (park, provider wait, poll
        // turn, slice end, end), which replay reaches by itself.
        #[cfg(feature = "record")]
        let preemptible = || !(*task).running.group.is_some_and(|group| group.fifo());
        #[cfg(not(feature = "record"))]
        let preemptible = || true;
        if !(*run).net.is_null() && preemptible() {
            (*run).probes_left -= 1;
            if (*run).probes_left == 0 {
                (*run).probes_left = LIVE_PROBE_INTERVAL;
                (*run).poll_net_now();
            }
            // Readiness another thread already queued is taken at every event.
            if (&(*run).readies).tokens_pending() {
                checkpoint();
            }
        }
    }
}

/// The one trigger for the spec's no-effect poll family. Record the result
/// before scheduling; never observe cancellation or change that result here.
#[inline(always)]
pub(super) unsafe fn poll_event(task: *mut Task, kind: u8, value: u64) {
    // SAFETY: forwarded caller contract.
    unsafe { poll_event_nonpoll(task) };
    if hirsel_core_layout::event::is_poll(kind, value) {
        // SAFETY: the active task exclusively owns its counter and event turn.
        unsafe {
            let state = NonNull::new_unchecked(task).as_mut();
            // The scheduler initializes/reset this private counter to 64 and
            // reaches this operation only while it is nonzero.
            state.running.polls_left = state.running.polls_left.wrapping_sub(1);
            if state.running.polls_left == 0 {
                poll_turn(task);
            }
        }
    }
}
#[cold]
#[inline(never)]
unsafe fn poll_turn(task: *mut Task) {
    // SAFETY: the active task owns the queue until switching to idle. Reset the
    // allowance even without a peer; effectful events never reach this path.
    unsafe {
        (*task).running.polls_left = POLLS_PER_TURN;
        let run = (*task).run;
        if !(*run).runnable.is_empty() {
            (*task).state = State::Ready;
            #[cfg(feature = "prof")]
            prof_state(task, State::Ready, Reason::None, 0);
            (*run).runnable.push(&mut (*run).tasks, (*task).key, true);
            switch_to_idle(task);
        }
    }
}
/// Cold refusal only: the successful admission's instruction path is untouched.
/// Snapshot the Capacity before scheduling so the poll never changes its result.
#[cold]
#[inline(never)]
pub(crate) fn capacity_refused(requested: u64, available: u64) -> Capacity {
    before_commit();
    event(CAPACITY, requested, available);
    Capacity {
        requested,
        available,
    }
}
#[cfg(feature = "prof")]
pub(super) unsafe fn prof_key(task: *mut Task) -> [u64; 2] {
    if task.is_null() {
        return [0, 0];
    }
    // SAFETY: caller pins the task and its scheduler. Both keys are immutable.
    unsafe { [(&(*(*task).run).tasks).profile.0, (*task).running.id] }
}

#[cfg(feature = "prof")]
pub fn prof_current_task() -> [u64; 2] {
    let task = crate::tasks::current_task();
    // SAFETY: either binding pins the task through the active callback or dispatch.
    unsafe {
        prof_key(if task.is_null() {
            CALLBACK_TASK.get()
        } else {
            task
        })
    }
}

#[cfg(feature = "prof")]
pub(super) unsafe fn prof_created(task: *mut Task, parent: *mut Task) {
    // SAFETY: caller pins both task keys.
    let ([unit, id], [parent_unit, parent_id]) = unsafe { (prof_key(task), prof_key(parent)) };
    prof::append(ProfKind::Task, &[unit, id, parent_unit, parent_id], &[]);
}

#[cfg(feature = "prof")]
pub(super) unsafe fn prof_state(task: *mut Task, state: State, reason: Reason, object: u64) {
    // SAFETY: the transition pins the task.
    prof::task_state(unsafe { prof_key(task) }, state, reason, object);
}

#[cfg(feature = "prof")]
pub(super) unsafe fn prof_dispatch(task: *mut Task, entering: bool) {
    if task.is_null() {
        return;
    }
    let index = crate::worker_tls::unit_turn_snapshot().0 as u64;
    // SAFETY: the dispatch pins the task.
    let [unit, id] = unsafe { prof_key(task) };
    let kind = if entering {
        ProfKind::DispatchBegin
    } else {
        ProfKind::DispatchEnd
    };
    prof::append(kind, &[unit, id, index], &[]);
}

#[cfg(feature = "prof")]
pub(super) unsafe fn prof_wake(task: *mut Task, kind: WakeSource, source: *mut Task, object: u64) {
    // SAFETY: the wake pins the destination and optional source.
    let ([unit, id], [src_unit, src_id]) = unsafe { (prof_key(task), prof_key(source)) };
    prof::append(
        ProfKind::Wake,
        &[unit, id, kind as u64, src_unit, src_id, object],
        &[],
    );
}
