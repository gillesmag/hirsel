use super::*;
use crate::provider::{ABORT_CANCEL, Provider, port::ProviderPort};

/// One issued PORT_NEXT, in the order the port registered it.
pub struct ParkedPortNext {
    pub task: u64,
    pub request: *mut crate::provider::Request,
}

/// Retarget a port's issued waits after the home tape has recorded or checked
/// their issues at the crossing. Validation precedes every retarget.
///
/// # Safety
/// The caller owns the running Unit and supplies its port's registration
/// tokens in order with no duplicates, as well as that port's exact root
/// handle. `issue` must only write or check the tape. It cannot run the
/// scheduler, change the requests or retain access to them.
pub unsafe fn promote_port_nexts(
    source: Provider,
    root: u64,
    tokens: &[u64],
    target: Provider,
    issue: impl FnOnce(&[ParkedPortNext]) -> Option<u64>,
) -> bool {
    let active = crate::tasks::current_task();
    // SAFETY: the running Unit owns the scheduler and every parked frame.
    unsafe {
        let Some(active) = active.as_ref() else {
            return false;
        };
        let Some(home) = active
            .running
            .group
            .filter(|home| home.owns_provider(&target))
        else {
            return false;
        };
        let run = active.run;
        let mut operations = Vec::with_capacity(tokens.len());
        let mut waits = Vec::with_capacity(tokens.len());
        for &token in tokens {
            let Some(task) = (*run)
                .parked
                .get(token)
                .and_then(|&key| (*run).tasks.resolve(key))
            else {
                return false;
            };
            let task = task.as_ref();
            let Some(member) = task.running.group.filter(|member| member.same(home)) else {
                return false;
            };
            if task.state != State::Provider {
                return false;
            }
            let op = &*task.operation;
            let request = &*op.request;
            if !matches!(op.state, OperationState::Issued { deadline: 0 })
                || !op.provider.is_same_cell(&source)
                || request.operation != hirsel_core_ids::host_op::PORT_NEXT
                || request.handle != root
            {
                return false;
            }
            operations.push(task.operation);
            waits.push(ParkedPortNext {
                task: member.task,
                request: op.request,
            });
        }
        let Some(handle) = issue(&waits) else {
            return false;
        };
        for operation in operations {
            let op = &mut *operation;
            if home.replaying() {
                // Replay owns subsequent readiness, including quiescence.
                op.provider.abort(op.request, op.token, ABORT_CANCEL);
                (*run).parked.remove(op.token);
            }
            (*op.request).handle = handle;
            op.provider = *ProviderPort::borrow(&target);
        }
        true
    }
}

#[cfg(feature = "record")]
pub fn provider_group() -> Option<crate::recording::group::Group> {
    let task = if crate::tasks::current_task().is_null() {
        CALLBACK_TASK.get()
    } else {
        crate::tasks::current_task()
    };
    // SAFETY: the callback's task is pinned for the synchronous callback.
    unsafe { task.as_ref().and_then(|t| t.running.group) }
}

#[cfg(feature = "record")]
pub fn provider_pump() -> bool {
    if !crate::tasks::current_task().is_null() {
        return false;
    }
    // SAFETY: CALLBACK_TASK pins its task during the callback.
    unsafe {
        CALLBACK_TASK
            .get()
            .as_ref()
            .is_some_and(|task| task.state != State::Running)
    }
}

#[cfg(feature = "record")]
pub unsafe fn live_index(task: *mut Task, group: crate::recording::group::Group) -> u64 {
    if group.task == 0 {
        return 0;
    }
    let mut index = 0;
    // SAFETY: the active committer owns its scheduler's creation list.
    unsafe {
        // The list is newest first. Each tape starts at its opener and assigns
        // child ordinals in creation order, so only older tasks can rank lower.
        let mut at = Task::older_task(task);
        while !at.is_null() {
            if (*at).state != State::Ended
                && (*at).running.group.is_some_and(|g| g.task < group.task)
            {
                index += 1;
            }
            at = Task::older_task(at);
        }
    }
    index
}

#[cfg(feature = "record")]
pub fn group_index() -> u64 {
    let task = crate::tasks::current_task();
    // SAFETY: CURRENT pins the task while a provider issues synchronously.
    unsafe {
        task.as_ref()
            .and_then(|t| t.running.group)
            .map_or(0, |g| live_index(task, g))
    }
}

#[cfg(feature = "record")]
#[derive(Clone, Copy)]
pub(crate) enum ReplayBoundary<'a> {
    Commit,
    Provider,
    PortNext(&'a Provider),
}

#[cfg(feature = "record")]
#[inline(always)]
pub(crate) fn replay_boundary(boundary: ReplayBoundary<'_>) {
    replay_boundary_for(crate::tasks::current_task(), boundary);
}

#[cfg(feature = "record")]
#[inline(always)]
#[expect(clippy::unwrap_used, reason = "a replayed task has a group")]
pub(crate) fn replay_boundary_for(task: *mut Task, boundary: ReplayBoundary<'_>) {
    // SAFETY: called with the active task. No scheduler reference survives a switch.
    unsafe {
        if task.is_null() || !(*task).running.replay {
            return;
        }
        let group = (*task).running.group.unwrap();
        if (*task).running.latest_pair {
            if !group.plain_fifo() {
                replay_boundary_pair(group);
            }
            return;
        }
        // Nothing due but a later dispatch's TURN: `turn` is the plain event
        // or that dispatch, which every arm below passes.
        if !group.due_before_turn() {
            return;
        }
        replay_boundary_slow(group, boundary);
    }
}

#[cfg(feature = "record")]
#[cold]
#[inline(never)]
fn replay_boundary_pair(group: crate::recording::group::Group) {
    use crate::recording::group::Turn;
    if !matches!(group.turn(), Turn::Fifo | Turn::Event(Some(_))) {
        group.fail();
    }
}

#[cfg(feature = "record")]
#[cold]
#[inline(never)]
unsafe fn replay_boundary_slow(
    group: crate::recording::group::Group,
    boundary: ReplayBoundary<'_>,
) {
    use crate::recording::group::Turn;
    let provider_entry = !matches!(boundary, ReplayBoundary::Commit);
    loop {
        match group.turn() {
            Turn::Fifo | Turn::Event(_) | Turn::Deadlock | Turn::Take | Turn::Dispatch(_) => {
                return;
            }
            Turn::Retired(id) if id == group.task => return,
            Turn::Wait(id) if id == group.task && provider_entry => return,
            Turn::Wait(id) if id == group.task => {
                group.fail();
                return;
            }
            Turn::Grant | Turn::Finish if group.task == 0 => {
                if provider_entry {
                    return;
                }
                group.fail();
                return;
            }
            // A FIFO record takes an input only where its task leaves the
            // processor by itself (poll_event), so this task runs on to that
            // point; an event first passes the input's position and diverges.
            Turn::Wake { .. }
            | Turn::Wait(_)
            | Turn::Cancel(_)
            | Turn::Done(_)
            | Turn::Observe(..)
            | Turn::Retired(_)
                if group.fifo() =>
            {
                return;
            }
            // Capture can only preempt for readiness at an event. Let an
            // uncrossed port reach its silent park at the start of a turn.
            Turn::Wake {
                reason: hirsel_tape_format::WakeReason::Ready,
                before_event: true,
                ..
            } if matches!(boundary, ReplayBoundary::PortNext(provider) if crate::cell::owns(provider)) =>
            {
                return;
            }
            _ => {
                // SAFETY: caller holds the active task; no scheduler borrow is live.
                unsafe { checkpoint() };
            }
        }
    }
}

#[cfg(feature = "record")]
pub fn before_tape_frame(group: Group, ending: bool) {
    tape_boundary(group, ending);
}

#[cfg(feature = "record")]
fn tape_boundary(group: Group, ending: bool) {
    let task = crate::tasks::current_task();
    // SAFETY: CURRENT pins the live opener; checkpoint borrows no task fields.
    unsafe {
        if task.is_null() || !(*task).running.replay || (*task).running.group.is_none() {
            return;
        }
        use crate::recording::group::Turn;
        loop {
            match group.turn() {
                Turn::Fifo | Turn::Event(None | Some(0)) | Turn::Take => return,
                // As in replay_boundary_for: a FIFO TURN waits for the dispatch.
                Turn::Dispatch(_) => return,
                Turn::Grant if !ending => return,
                Turn::Finish | Turn::Deadlock => return,
                Turn::Grant => {
                    group.fail();
                    return;
                }
                _ => {
                    checkpoint();
                }
            }
        }
    }
}

#[cfg(feature = "record")]
pub fn attach_tape(group: Group) {
    let task = crate::tasks::current_task();
    if !task.is_null() {
        // SAFETY: the entry fixture owns the running task and its scheduler.
        unsafe {
            (*(*task).run).tape = Some(group);
            join(&mut *task, group);
        }
    }
}

#[cfg(feature = "record")]
pub(super) fn join(task: &mut Task, group: Group) {
    task.running.group = Some(group);
    task.running.replay = group.replaying();
    task.running.arc_runtime |= task.running.replay;
    task.running.arc_hooks = true;
}

#[cfg(feature = "record")]
pub fn detach_tape(group: Group) {
    let task = crate::tasks::current_task();
    if !task.is_null() {
        // SAFETY: the active task owns the scheduler through the seal.
        unsafe {
            let tape = &mut (*(*task).run).tape;
            if tape.is_some_and(|open| open.same(group)) {
                *tape = None;
            }
            if (*task).running.group.is_some_and(|open| open.same(group)) {
                (*task).running.group = None;
                (*task).running.replay = false;
            }
        }
    }
}

impl Scheduler {
    /// Seal an open tape at quiescence; a replay that diverged prints its
    /// verdict and exits.
    pub(super) fn seal_quiescent(&mut self) {
        if let Some((unit, fault)) = self.tape.take().and_then(|tape| tape.seal_deadlock().err()) {
            let mut line = crate::recording::format_verdict(fault, 0, &unit);
            line.push('\n');
            // SAFETY: stderr is fd 2 and `line` is valid for its length.
            unsafe {
                let _ = libc::write(2, line.as_ptr().cast(), line.len());
                libc::_exit(1);
            }
        }
    }

    /// A replay takes every connection arrival from its stream and no take is
    /// due (`lang_waits`), so an idle replay reaches no later frame: it ends
    /// `Diverged(Idle)`. False when the run is not replaying.
    pub(super) fn replay_idle(&mut self) -> bool {
        if let Some(tape) = self.tape.filter(|group| group.replaying()) {
            tape.idle();
            self.stop_quiescent();
            return true;
        }
        false
    }

    pub(super) unsafe fn live_recorded_tasks(&self) -> Vec<(u64, *mut Task)> {
        let mut live = Vec::new();
        let mut task = self.tasks.first_task();
        // SAFETY: the dispatcher owns the creation list.
        unsafe {
            while !task.is_null() {
                if (*task).state != State::Ended
                    && let Some(member) = (*task).running.group
                {
                    live.push((member.task, task));
                }
                task = Task::older_task(task);
            }
        }
        live.sort_unstable_by_key(|&(id, _)| id);
        live
    }

    pub(super) unsafe fn recorded_task(&self, id: u64) -> *mut Task {
        let mut task = self.tasks.first_task();
        // SAFETY: scheduler owns the creation list; retired tasks are unlinked.
        unsafe {
            while !task.is_null() {
                if (*task).running.group.is_some_and(|g| g.task == id) {
                    return task;
                }
                task = Task::older_task(task);
            }
        }
        ptr::null_mut()
    }

    /// Record each new dispatch. A direct continuation keeps its turn.
    pub(super) unsafe fn record_turn(&self, task: *mut Task) {
        // SAFETY: the dispatcher owns the task until it switches to it.
        unsafe {
            if !(*task).running.replay
                && let Some(group) = (*task).running.group
            {
                group.dispatch();
            }
        }
    }

    /// Test before applying any clock wake in this pump. A clock made ready by
    /// the tape is already in the FIFO when the following port wake arrives.
    fn can_idle_before_tape_wake(&self) -> bool {
        self.runnable.is_empty()
            && self.timers.deadline().is_none()
            && !self.has_outside_wait()
            && !self.readies.has_pending()
            && self.cancels.is_empty()
            && !crate::run_stop::is_ended()
            && (self.net.is_null() || !crate::units::on_unit() || !crate::units::has_xready())
    }

    /// Record writes a turn's inputs in two places: CANCEL before its
    /// cancels, then WAKE and DONE at its readiness. Replay takes each at the
    /// same place: `readiness` false takes only CANCEL, true takes the rest.
    pub(super) unsafe fn take_tape_inputs(&mut self, phase: crate::tasks::host_input::WakePhase) {
        if self.tape.is_none() {
            return;
        }
        // SAFETY: idle owns tasks; retirement removes queued requests.
        unsafe {
            for key in std::mem::take(&mut self.outside_cancels) {
                let Some(task) = self.tasks.resolve(key) else {
                    continue;
                };
                let task = task.as_ptr();
                if let Some(group) = (*task).running.group
                    && group.cancel(None)
                {
                    cancel_flag(task).store(true, Ordering::Release);
                    if (*task).state == State::Provider {
                        self.cancels.push(key);
                    }
                    self.wake_cancelled(task);
                }
            }
            if let Some(group) = self.tape {
                use crate::recording::group::Turn;
                // No WAKE, CANCEL, DONE or OBSERVE is due while the next frame
                // is later, or is the TURN of the dispatch after these inputs.
                let mut idle_clock_woke = false;
                while group.due_before_turn() {
                    let turn = group.turn();
                    if phase == crate::tasks::host_input::WakePhase::Cancellation
                        && !matches!(turn, Turn::Cancel(_))
                    {
                        break;
                    }
                    let id = match turn {
                        Turn::Wake { task: id, .. }
                        | Turn::Cancel(id)
                        | Turn::Done(id)
                        | Turn::Observe(id, _) => id,
                        _ => break,
                    };
                    let after_idle_clocks = std::mem::take(&mut idle_clock_woke);
                    let target = self.recorded_task(id);
                    if target.is_null() {
                        group.fail();
                        break;
                    }
                    match turn {
                        Turn::Cancel(_) if (*target).state != State::Ended => {
                            group.consume_input();
                            cancel_flag(target).store(true, Ordering::Release);
                            if (*target).state == State::Provider {
                                self.wake_operation(target, Wake::Cancel);
                            }
                            self.wake_cancelled(target);
                        }
                        Turn::Wake { reason, .. }
                            if (*target).state == State::Provider
                                && (*(*target).operation).provider.is_served() =>
                        {
                            let wake = match reason {
                                hirsel_tape_format::WakeReason::Ready => Wake::Ready,
                                hirsel_tape_format::WakeReason::Deadline => Wake::Timer,
                            };
                            self.wake_operation(target, wake);
                            if after_idle_clocks
                                && wake == Wake::Ready
                                && (*target).state == State::Provider
                                && matches!(
                                    (*(*target).operation).state,
                                    OperationState::Issued { .. }
                                )
                                && (*(*(*target).operation).request).operation
                                    == hirsel_core_ids::host_op::PORT_NEXT
                            {
                                // Capture marks the empty servers before posting the idle
                                // clock and port tokens together. Only the clock's tape
                                // wake made this previously idle dispatcher runnable.
                                let decision = self.quiet();
                                self.active();
                                if matches!(decision, crate::readiness::quiescence::Decision::Run) {
                                    self.wake_operation(target, wake);
                                }
                            }
                            if (*target).state != State::Ready {
                                // A local waiter can still need quiescence
                                // before its callback can deliver the wake.
                                break;
                            }
                        }
                        Turn::Wake { reason, .. }
                            if (*target).state == State::Provider
                                && matches!(
                                    (*(*target).operation).state,
                                    OperationState::Waiting
                                ) =>
                        {
                            let op = &*(*target).operation;
                            idle_clock_woke = reason == hirsel_tape_format::WakeReason::Ready
                                && (*op.request).operation == hirsel_core_ids::host_op::CLOCK_IDLE
                                && op.provider.driven_by(group)
                                && (after_idle_clocks || self.can_idle_before_tape_wake());
                            group.consume_input();
                            group.cancel_wait(op.request);
                            self.runnable(
                                target,
                                OperationState::ReadyToIssue,
                                #[cfg(feature = "prof")]
                                Wake::Ready,
                            );
                        }
                        Turn::Wake {
                            reason: hirsel_tape_format::WakeReason::Deadline,
                            ..
                        } if (*target).channel_tape == ChannelTape::Parked
                            && (*target).state.channel_deadline() =>
                        {
                            self.wake_channel_deadline(target);
                        }
                        Turn::Done(_)
                            if (*target).state == State::Provider
                                && (*(*target).operation).provider.driven_by(group)
                                && matches!(
                                    (*(*target).operation).state,
                                    OperationState::Issued { .. }
                                ) =>
                        {
                            self.wake_operation(target, Wake::Ready);
                        }
                        Turn::Observe(_, hirsel_tape_format::Phase::Resume)
                            if (*target).state == State::Provider
                                && (*(*target).operation).provider.is_served()
                                && matches!(
                                    (*(*target).operation).state,
                                    OperationState::Issued { .. }
                                ) =>
                        {
                            self.wake_operation(target, Wake::Ready);
                        }
                        _ => {
                            group.fail();
                            break;
                        }
                    }
                }
            }
        }
    }
}
