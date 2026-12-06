//! Provider operation execution, scheduler wakes, and standalone waits.
use super::*;
use crate::provider::port::ProviderPort;
use crate::provider::{
    ABORT_CANCEL, ABORT_DEADLINE, STEP_DONE, STEP_PENDING, Step, WAIT_PARK, WAIT_READY, WAIT_UNTIL,
};

// Time the actual callback, preserving which provider the operation calls.
macro_rules! provider_callback {
    ($token:expr, $phase:ident, $call:expr) => {{
        #[cfg(feature = "prof")]
        let _callback = prof::Callback::begin($token, prof::Phase::$phase);
        $call
    }};
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Wake {
    /// The task has just parked its operation.
    Parked,
    Ready,
    Cancel,
    Timer,
}

impl Scheduler {
    pub(super) unsafe fn runnable(
        &mut self,
        task: *mut Task,
        state: OperationState,
        #[cfg(feature = "prof")] wake: Wake,
    ) {
        // SAFETY: the task is parked; its operation frame is pinned.
        unsafe {
            #[cfg(feature = "prof")]
            if prof::enabled() {
                let op = &mut *(*task).operation;
                prof::pending(op.token, std::mem::take(&mut op.prof_pending));
                let request = &*op.request;
                use hirsel_core_ids::host_op as host;
                let source = match wake {
                    Wake::Cancel => WakeSource::Cancel,
                    Wake::Timer => WakeSource::Timer,
                    Wake::Ready
                        if op.provider.is_os()
                            && (host::unix_operation(request.operation)
                                || host::net_operation(request.operation)) =>
                    {
                        WakeSource::Net
                    }
                    _ => WakeSource::Unknown,
                };
                prof_wake(task, source, ptr::null_mut(), op.token);
            }
            self.parked.remove((*(*task).operation).token);
            self.timers.remove(&mut self.tasks, (*task).key);
            (*(*task).operation).state = state;
            self.ready(task);
        }
    }

    /// Run the parked operation's callback for one wake, at that moment and
    /// outside any task. Returns true only when an operation that has just
    /// entered W is ready at once: the task continues to issue without a
    /// scheduling point, exactly as if it had not parked.
    pub(super) unsafe fn wake_operation(&mut self, task: *mut Task, wake: Wake) -> bool {
        // SAFETY: called only by the idle scheduler with no current task; the
        // operation frame lives on the parked task's stack until it delivers.
        unsafe {
            debug_assert!(crate::tasks::current_task().is_null());
            #[cfg(feature = "unit-check")]
            if wake == Wake::Ready {
                ROUTE_WAKES.set(ROUTE_WAKES.get() + 1);
            }
            // A request that may not take effect now changes nothing: no wait,
            // no abort, no issue skipped. It stays pending for the task's next
            // cancellation point (CONC-7, FAIL-11, CONC-8).
            let op = (*task).operation;
            if wake == Wake::Cancel && !(*op).observes_cancel {
                return false;
            }
            #[cfg(feature = "prof")]
            if wake != Wake::Parked {
                prof::pending((*op).token, std::mem::take(&mut (*op).prof_pending));
            }
            let _callback = CallbackTask::new(task);
            let p = (*op).provider;
            let (request, token) = ((*op).request, (*op).token);
            match (*op).state {
                OperationState::ReadyToIssue | OperationState::ReadyToDeliver(_) => false,
                OperationState::Waiting => {
                    let starting = wake == Wake::Parked;
                    let w = match (*op).entered.take() {
                        Some(w) => w,
                        None => {
                            #[cfg(feature = "unit-check")]
                            if starting {
                                FIRST_WAITS.set((FIRST_WAITS.get().0, FIRST_WAITS.get().1 + 1));
                            }
                            provider_callback!(token, Wait, p.wait::<false>(request, token))
                        }
                    };
                    // A cancel in W still runs wait at the wake (REPLAY-SPEC §3).
                    // Cancellation wins even if the callback returns Ready.
                    if wake == Wake::Cancel {
                        // A cell forgets the wait's registration (FAIL-15).
                        if (*request).operation == crate::foreign::WAIT_OP || p.is_served() {
                            provider_callback!(token, Abort, p.abort(request, token, ABORT_CANCEL));
                        }
                        #[cfg(feature = "record")]
                        {
                            if let Some((source, handle)) = p.clock_source(&*request) {
                                let original = (*request).handle;
                                (*request).handle = handle;
                                provider_callback!(
                                    token,
                                    Abort,
                                    (source.abort)(source.state, request, token, ABORT_CANCEL)
                                );
                                (*request).handle = original;
                            }
                            if let Some(group) = (*task).running.group {
                                group.cancel_wait(request);
                            }
                        }
                        self.runnable(
                            task,
                            OperationState::ReadyToDeliver(None),
                            #[cfg(feature = "prof")]
                            wake,
                        );
                        return false;
                    }
                    match w.kind {
                        WAIT_READY if starting => {
                            (*op).state = OperationState::ReadyToIssue;
                            return true;
                        }
                        WAIT_READY => {
                            #[cfg(feature = "record")]
                            if let Some(group) = (*task).running.group {
                                let reason = if wake == Wake::Timer {
                                    hirsel_tape_format::WakeReason::Deadline
                                } else {
                                    hirsel_tape_format::WakeReason::Ready
                                };
                                if p.is_served() {
                                    group.wake_local(reason);
                                } else {
                                    group.wake(request, reason);
                                }
                            }
                            self.runnable(
                                task,
                                OperationState::ReadyToIssue,
                                #[cfg(feature = "prof")]
                                wake,
                            );
                            return false;
                        }
                        WAIT_UNTIL => {
                            self.timers.remove(&mut self.tasks, (*task).key);
                            self.timers
                                .insert(&mut self.tasks, (*task).key, w.deadline_ns);
                        }
                        WAIT_PARK => self.timers.remove(&mut self.tasks, (*task).key),
                        _ => {
                            stop::record_static(b"Provider");
                            return false;
                        }
                    }
                    #[cfg(feature = "prof")]
                    if (*op).prof_pending == 0 {
                        (*op).prof_pending = prof::timing_start();
                    }
                    self.parked.insert(token, (*task).key);
                    if starting {
                        self.settle(task);
                    }
                    false
                }
                OperationState::Issued { .. } => {
                    match wake {
                        Wake::Parked => self.settle(task),
                        Wake::Ready => {
                            let step = provider_callback!(token, Resume, p.resume(request, token));
                            #[cfg(feature = "record")]
                            if step.kind == STEP_DONE
                                && p.is_served()
                                && let Some(group) = (*task).running.group
                            {
                                group.wake_local(hirsel_tape_format::WakeReason::Ready);
                            }
                            self.stepped(task, step);
                        }
                        Wake::Cancel | Wake::Timer => {
                            let reason = if wake == Wake::Cancel {
                                ABORT_CANCEL
                            } else {
                                ABORT_DEADLINE
                            };
                            #[cfg(feature = "record")]
                            if wake == Wake::Timer
                                && p.is_served()
                                && let Some(group) = (*task).running.group
                            {
                                group.wake_local(hirsel_tape_format::WakeReason::Deadline);
                            }
                            let outcome =
                                provider_callback!(token, Abort, p.abort(request, token, reason));
                            self.runnable(
                                task,
                                OperationState::ReadyToDeliver(Some(outcome)),
                                #[cfg(feature = "prof")]
                                wake,
                            );
                        }
                    }
                    false
                }
            }
        }
    }

    /// An issue or resume answered: Done delivers, Pending stays in I with the
    /// step's own deadline (0 is none).
    unsafe fn stepped(&mut self, task: *mut Task, step: Step) {
        // SAFETY: as wake_operation.
        unsafe {
            match step.kind {
                STEP_DONE => self.runnable(
                    task,
                    OperationState::ReadyToDeliver(Some(step.outcome)),
                    #[cfg(feature = "prof")]
                    Wake::Ready,
                ),
                STEP_PENDING => {
                    #[cfg(feature = "prof")]
                    {
                        (*(*task).operation).prof_pending = prof::timing_start();
                    }
                    self.parked.insert((*(*task).operation).token, (*task).key);
                    self.timers.remove(&mut self.tasks, (*task).key);
                    (*(*task).operation).state = OperationState::Issued {
                        deadline: step.deadline_ns,
                    };
                    if step.deadline_ns != 0 {
                        self.timers
                            .insert(&mut self.tasks, (*task).key, step.deadline_ns);
                    }
                }
                _ => stop::record_static(b"Provider"),
            }
        }
    }

    /// A cancellation request made while the operation was not parked applies
    /// at its park; readies are taken at the next turn, before it.
    unsafe fn settle(&mut self, task: *mut Task) {
        // SAFETY: as wake_operation.
        unsafe {
            let op = (*task).operation;
            if (*op).observes_cancel && cancel_flag(task).load(Ordering::Acquire) {
                self.wake_operation(task, Wake::Cancel);
            }
            if let OperationState::Issued { deadline } = (*op).state
                && deadline != 0
                && Task::armed(task).is_none()
            {
                self.timers.insert(&mut self.tasks, (*task).key, deadline);
            }
        }
    }
}

/// Settle `task`'s issued served call before its stack or frame record goes
/// (FAIL-17). The call's request lives there, and its server may read the
/// request until the call is settled under the port lock: settling here waits
/// out a read in progress, and a later read finds the call settled.
/// # Safety
/// The dispatcher has exited and still owns the task, whose stack is mapped.
pub(super) unsafe fn settle_served_at_end(task: *mut Task) {
    // SAFETY: a task parked in Provider pins its operation and request.
    unsafe {
        if (*task).state != State::Provider {
            return;
        }
        let op = (*task).operation;
        if !matches!((*op).state, OperationState::Issued { .. }) {
            return;
        }
        let (request, token) = ((*op).request, (*op).token);
        if let Some((cell, handle)) = (*op).provider.served_target(&*request) {
            let _callback = CallbackTask::new(task);
            let original = (*request).handle;
            (*request).handle = handle;
            (cell.abort)(cell.state, request, token, ABORT_CANCEL);
            (*request).handle = original;
        }
    }
}

/// The end of operation `token`'s profile span.
#[cfg(feature = "prof")]
fn prof_io_end(token: u64, outcome: &crate::provider::Outcome) {
    prof::append(
        ProfKind::IoEnd,
        &[
            token,
            outcome.written,
            u64::from(outcome.error.tag),
            u64::from(outcome.error.code),
            u64::from(outcome.status),
        ],
        &[],
    );
}
/// `$call`'s outcome, ending its profile span when it was delivered; a
/// returnable park ends it at the resume that delivers.
macro_rules! provider_outcome_opt {
    ($token:expr, $call:expr) => {{
        let outcome: Option<crate::provider::Outcome> = $call;
        #[cfg(feature = "prof")]
        if let Some(outcome) = &outcome {
            prof_io_end($token, outcome);
        }
        outcome
    }};
}

/// W and I of one operation (REPLAY-SPEC section 3, driver steps 2 to 6). Runs
/// in the task; `wait`, `resume` and `abort` run with no task current, and
/// `deliver` once. Returns what `deliver` returned and records in `issued`
/// what the provider produced; or returns Cancelled, recording nothing, when
/// the operation was cancelled in W.
///
/// The first `wait` is made here, on the task's stack, with no task current,
/// and not by switching to the scheduler and back. The two are the same call:
/// a wait at entry happens at the task's own time, not at a wake. Under the
/// switch the scheduler calls `wait` straight after the task parks, before it
/// takes any wake or pops any task, and on Ready it switches straight back to
/// the same task. So between entry and the call no other task runs, no event
/// is emitted, and no ready, cancellation request or timer is taken. The
/// callback sees no task (`CURRENT` is null in both), the same thread, the
/// same request and token, and the same event position, so the OS provider, a
/// wrapper and a tape that records waits all observe and record the same
/// thing. Resuming the task re-binds the payer it already had bound, a no-op.
/// What differs is only the stack the callback runs on: the task's own stack,
/// as for `issue`, which already runs there. An Until or Park answer parks the
/// task with the answer, and the scheduler applies it exactly as it would have
/// applied its own call's answer (`Operation::entered`).
/// `provider_s0_tests::s0_direct_entry_wait_matches_the_scheduler_switch`
/// compares the two paths.
/// # Safety
/// The provider is installed; request is pinned through delivery.
#[inline(always)]
#[expect(clippy::unreachable, reason = "a stackful op never parks")]
pub unsafe fn provider_operation(
    context: *mut Context,
    provider: &crate::provider::Provider,
    request: *mut crate::provider::Request,
    delivery: ProviderDelivery<'_>,
) -> crate::provider::Outcome {
    // SAFETY: forwarded; the stackful form always ends with an outcome.
    unsafe {
        provider_operation_in::<false>(context, provider, request, delivery)
            .unwrap_or_else(|| unreachable!("a stackful operation never returns parked"))
    }
}

#[derive(Default)]
pub struct ProviderDelivery<'a> {
    pub issued: Option<&'a mut Option<crate::provider::Outcome>>,
    pub aborted: Option<crate::provider::IoError>,
}
/// `provider_operation` in the returnable form: None means the operation
/// parked with its state in the task's frame record, and the caller returns
/// through its represented frames (`hirsel_core_frame_record`).
/// # Safety
/// As `provider_operation`; the request lives in the current task's frame
/// record, which exists.
#[inline(always)]
pub unsafe fn provider_operation_returnable(
    context: *mut Context,
    provider: &crate::provider::Provider,
    request: *mut crate::provider::Request,
) -> Option<crate::provider::Outcome> {
    // SAFETY: forwarded.
    unsafe {
        provider_operation_in::<true>(context, provider, request, ProviderDelivery::default())
    }
}
#[inline(always)]
unsafe fn provider_operation_in<const RETURNABLE: bool>(
    context: *mut Context,
    provider: &crate::provider::Provider,
    request: *mut crate::provider::Request,
    delivery: ProviderDelivery<'_>,
) -> Option<crate::provider::Outcome> {
    let provider = ProviderPort::borrow(provider);
    let task = crate::tasks::current_task();
    // SAFETY: provider contract; request pinned by the caller through delivery.
    unsafe {
        if task.is_null() {
            return slow_alone(context, provider, request, delivery);
        }
        let token = crate::readiness::operation_token_for(&(*(*task).run).readies);
        #[cfg(feature = "prof")]
        prof_io_begin(prof_key(task), token, &*request);
        #[cfg(feature = "unit-check")]
        if SCHEDULER_ENTRY.get() {
            let start = Start::Entry(None);
            return provider_outcome_opt!(
                token,
                off_fast_path::<RETURNABLE>(
                    context, task, provider, request, token, start, delivery
                )
            );
        }
        #[cfg(feature = "unit-check")]
        FIRST_WAITS.set((FIRST_WAITS.get().0 + 1, FIRST_WAITS.get().1));
        // Identity may select a call form, never behaviour: this branch selects
        // only which callbacks the one body `operation` is instantiated
        // with, so a provider that forwards to the OS provider is
        // indistinguishable from it (REPLAY-SPEC section 3, as amended by the
        // orchestrator's 2026-11-16 ruling on review 1025 F2).
        if own_callbacks(provider.has_os_callbacks()) {
            provider_outcome_opt!(
                token,
                operation::<true, RETURNABLE>(context, task, provider, request, token, delivery)
            )
        } else {
            provider_outcome_opt!(
                token,
                operation::<false, RETURNABLE>(context, task, provider, request, token, delivery)
            )
        }
    }
}
/// Leave the fast path in the form the caller runs.
#[inline(always)]
unsafe fn off_fast_path<const RETURNABLE: bool>(
    context: *mut Context,
    task: *mut Task,
    provider: &ProviderPort,
    request: *mut crate::provider::Request,
    token: u64,
    start: Start,
    delivery: ProviderDelivery<'_>,
) -> Option<crate::provider::Outcome> {
    // SAFETY: forwarded.
    unsafe {
        if RETURNABLE {
            returnable(context, task, provider, request, token, start)
        } else {
            Some(slow(
                context, task, provider, request, token, start, delivery,
            ))
        }
    }
}
/// The fast path of `provider_operation` with a scheduler: one body for every
/// provider, generic only over how it calls `wait` and `deliver`.
/// # Safety
/// As `provider_operation`; `task` is the current task.
#[inline(always)]
unsafe fn operation<const OS_CALLBACKS: bool, const RETURNABLE: bool>(
    context: *mut Context,
    task: *mut Task,
    provider: &ProviderPort,
    request: *mut crate::provider::Request,
    token: u64,
    delivery: ProviderDelivery<'_>,
) -> Option<crate::provider::Outcome> {
    // SAFETY: provider contract; request pinned by the caller through delivery.
    unsafe {
        CALLBACK_TASK.set(task);
        unsafe { crate::tasks::running::bind(ptr::null_mut()) };
        let wait = provider_callback!(token, Wait, provider.wait::<OS_CALLBACKS>(request, token));
        unsafe { crate::tasks::running::bind(task.cast()) };
        CALLBACK_TASK.set(ptr::null_mut());
        if wait.kind != WAIT_READY {
            let start = Start::Entry(Some(wait));
            return off_fast_path::<RETURNABLE>(
                context, task, provider, request, token, start, delivery,
            );
        }
        let step = provider_callback!(token, Issue, provider.issue(request, token));
        if step.kind != STEP_DONE {
            let start = Start::Issued(step);
            return off_fast_path::<RETURNABLE>(
                context, task, provider, request, token, start, delivery,
            );
        }
        #[cfg(any(feature = "charge-observation", feature = "unit-check"))]
        if step.outcome.error.code == libc::EIO as u32 && crate::io_sweep::take_undelivered(request)
        {
            return Some(step.outcome);
        }
        if let Some(issued) = delivery.issued {
            *issued = Some(step.outcome);
        }
        let outcome = provider_callback!(
            token,
            Deliver,
            provider.deliver::<OS_CALLBACKS>(request, step.outcome)
        );
        if delivery.aborted == Some(outcome.error) {
            check_abort(context, (*request).site);
        }
        Some(outcome)
    }
}

#[cold]
#[inline(never)]
unsafe fn slow_alone(
    context: *mut Context,
    provider: &ProviderPort,
    request: *mut crate::provider::Request,
    delivery: ProviderDelivery<'_>,
) -> Option<crate::provider::Outcome> {
    // Register before issuing a token so a ready from either callback lands.
    let registration = AloneWait::enter();
    let token = crate::readiness::operation_token_for(&registration.0);
    let provider = *provider;
    // SAFETY: forwarded.
    unsafe {
        #[cfg(feature = "prof")]
        prof_io_begin([0, 0], token, &*request);
        let outcome = alone(context, &provider, request, token, registration);
        provider_outcome_opt!(
            token,
            Some(delivered(
                context, &provider, request, token, outcome, delivery
            ))
        )
    }
}

#[cfg(feature = "prof")]
fn prof_io_begin([unit, id]: [u64; 2], token: u64, request: &crate::provider::Request) {
    prof::append(
        ProfKind::IoBegin,
        &[token, unit, id, u64::from(request.operation), request.site],
        &[],
    );
}
/// An operation that parks. The provider is copied before the first park.
#[cold]
#[inline(never)]
unsafe fn slow(
    context: *mut Context,
    task: *mut Task,
    provider: &ProviderPort,
    request: *mut crate::provider::Request,
    token: u64,
    start: Start,
    delivery: ProviderDelivery<'_>,
) -> crate::provider::Outcome {
    // SAFETY: the current fiber owns the context and the request.
    let mut op = unsafe { Operation::new(context, provider, request, token) };
    // SAFETY: the frame outlives every park; the scheduler clears no field.
    unsafe {
        let mut next = op.begin(start);
        loop {
            match next {
                Next::Park => {
                    (*task).operation = &mut op;
                    park_operation(task);
                    next = op.advance(None);
                }
                Next::Done(outcome) => {
                    (*task).operation = ptr::null_mut();
                    return delivered(context, &op.provider, request, token, outcome, delivery);
                }
            }
        }
    }
}
/// The end of an operation that left the fast path, in either form.
/// # Safety
/// As `slow`; the operation has ended.
unsafe fn delivered(
    context: *mut Context,
    provider: &ProviderPort,
    request: *mut crate::provider::Request,
    #[cfg_attr(not(feature = "prof"), allow(unused_variables))] token: u64,
    outcome: Option<crate::provider::Outcome>,
    delivery: ProviderDelivery<'_>,
) -> crate::provider::Outcome {
    // SAFETY: forwarded.
    unsafe {
        let Some(outcome) = outcome else {
            // The scheduler failed the operation in W because a request is
            // pending and unshielded. A typed wait reports it as an error value.
            if let Some(error) = delivery.aborted {
                let observed = check_abort(context, (*request).site);
                debug_assert!(observed);
                return crate::provider::Outcome {
                    error,
                    ..Default::default()
                };
            }
            let observed = check_cancel(context, (*request).site);
            debug_assert_eq!(observed, 1);
            return crate::provider::Outcome::CANCELLED;
        };
        #[cfg(any(feature = "charge-observation", feature = "unit-check"))]
        if outcome.error.code == libc::EIO as u32 && crate::io_sweep::take_undelivered(request) {
            return outcome;
        }
        if let Some(issued) = delivery.issued {
            *issued = Some(outcome);
        }
        let outcome =
            provider_callback!(token, Deliver, provider.deliver::<false>(request, outcome));
        if delivery.aborted == Some(outcome.error) {
            check_abort(context, (*request).site);
        }
        outcome
    }
}
/// The returnable form of `slow` with a scheduler: the operation's state is
/// built in the task's frame record, and a park returns None instead of
/// switching, so the caller gives its stack back through its represented frames.
#[cold]
#[inline(never)]
unsafe fn returnable(
    context: *mut Context,
    task: *mut Task,
    provider: &ProviderPort,
    request: *mut crate::provider::Request,
    token: u64,
    start: Start,
) -> Option<crate::provider::Outcome> {
    // SAFETY: the record outlives every park; the scheduler clears no field.
    unsafe {
        let op = (*task)
            .frame
            .as_ref()
            .unwrap_or_else(|| crate::run_stop::stop_static(b"FrameRecord"))
            .operation();
        op.write(Operation::new(
            (*task).running.context,
            provider,
            request,
            token,
        ));
        match (*op).begin(start) {
            Next::Park => {
                park_returnable(task, op);
                None
            }
            Next::Done(produced) => Some(delivered(
                context,
                &(*op).provider,
                request,
                token,
                produced,
                ProviderDelivery::default(),
            )),
        }
    }
}
/// Resume a returnable operation the scheduler made runnable: the same step
/// the stackful form takes after its switch back. None means it parked again.
/// # Safety
/// The current task's operation is the one in its frame record.
#[expect(clippy::unwrap_used, reason = "a resumed op has its frame")]
pub unsafe fn resume_returnable(context: *mut Context) -> Option<crate::provider::Outcome> {
    // The stackful form holds this commit from its resume through delivery.
    // SAFETY: by the contract.
    unsafe {
        let task = crate::tasks::current_task();
        let op = (*task).operation;
        debug_assert!(op == (*task).frame.as_ref().unwrap().operation().cast());
        match (*op).advance(None) {
            Next::Park => {
                park_returnable(task, op);
                None
            }
            Next::Done(produced) => {
                (*task).operation = ptr::null_mut();
                let request = (*op).request;
                let outcome = delivered(
                    context,
                    &(*op).provider,
                    request,
                    (*op).token,
                    produced,
                    ProviderDelivery::default(),
                );
                #[cfg(feature = "prof")]
                prof_io_end((*op).token, &outcome);
                Some(outcome)
            }
        }
    }
}
/// Park as `park_operation` does, in the same order, but leave the switch to
/// `start`, after the represented frames have returned.
unsafe fn park_returnable(task: *mut Task, op: *mut Operation) {
    // SAFETY: the active task owns its operation and record.
    unsafe {
        (*task).operation = op;
        mark_parked(task);
        give_back(task);
    }
}
/// The stack release every returnable park ends with: the task returns its
/// stack through its represented frames (`start` switches to the dispatcher,
/// which unmounts it).
pub(super) unsafe fn give_back(task: *mut Task) {
    // SAFETY: the active task owns its record.
    unsafe { (*task).stackless = true };
}
/// Test-only: make the scheduler call the first `wait` (switch out and back),
/// to compare against the direct call.
#[cfg(feature = "unit-check")]
thread_local! { pub static SCHEDULER_ENTRY: Local<bool> = const { Local::new(false) }; }
/// Test-only: first waits made (directly by the task, by the scheduler after
/// the switch), so the comparison sees which path each of its halves took.
#[cfg(feature = "unit-check")]
thread_local! { pub static FIRST_WAITS: Local<(usize, usize)> = const { Local::new((0, 0)) }; }
/// Test-only: false calls the OS provider's own callbacks through their
/// pointers too; the direct calls taken are counted, so a comparison sees
/// which form each of its runs used.
#[cfg(feature = "unit-check")]
thread_local! {
    pub static OS_DIRECT: Local<bool> = const { Local::new(true) };
    pub static OS_DIRECT_CALLS: Local<usize> = const { Local::new(0) };
}
unsafe fn park_operation(task: *mut Task) {
    // SAFETY: the active task switches to its scheduler, which reads the
    // operation before any other task runs.
    unsafe {
        mark_parked(task);
        switch_to_idle(task);
    }
}
/// The scheduler-visible half of a park, shared by both forms.
unsafe fn mark_parked(task: *mut Task) {
    // SAFETY: as park_operation.
    unsafe {
        let op = (*task).operation;
        if matches!((*op).state, OperationState::Issued { .. }) {
            (*(*task).run).parked.insert((*op).token, (*task).key);
        }
        #[cfg(feature = "prof")]
        {
            (*op).prof_pending = if (*op).entered.is_some()
                || matches!((*op).state, OperationState::Issued { .. })
            {
                prof::timing_start()
            } else {
                0
            };
            let reason = if matches!(
                (*(*op).request).operation,
                hirsel_core_ids::host_op::SLEEP_UNTIL | hirsel_core_ids::host_op::SLEEP_UNTIL_WALL
            ) {
                Reason::Timer
            } else {
                Reason::ProviderIo
            };
            prof_state(task, State::Provider, reason, (*op).token);
        }
        (*task).state = State::Provider;
    }
}
/// An operation with no scheduler (a direct ABI caller, or run teardown): no
/// other task exists, so this thread waits for the wake itself. Callbacks see
/// no task, as under a scheduler. Cancellation is checked only at entry: no
/// task exists to request it later.
unsafe fn alone(
    context: *mut Context,
    provider: &ProviderPort,
    request: *mut crate::provider::Request,
    token: u64,
    registration: AloneWait,
) -> Option<crate::provider::Outcome> {
    let p = provider;
    // This thread's waiter was registered before issuing `token`, so a ready
    // from inside `wait` or `issue` is not lost. The token is fresh, so the
    // stale tokens cleared here are other operations'.
    let readies = registration.0.clone();
    struct AloneNet(Readies);
    impl Drop for AloneNet {
        fn drop(&mut self) {
            self.0.set_thread_poller(None);
        }
    }
    let _network = AloneNet(readies.clone());
    readies.take(0);
    let wait = |deadline| {
        #[cfg(feature = "prof")]
        let start = prof::timing_start();
        // SAFETY: the registration and context outlive this wait.
        let ready = unsafe { host_input::wait_alone(context, &readies, token, deadline) };
        #[cfg(feature = "prof")]
        prof::pending(token, start);
        ready
    };
    // SAFETY: provider contract; request pinned by the caller.
    unsafe {
        loop {
            let w = provider_callback!(token, Wait, p.wait::<false>(request, token));
            match w.kind {
                WAIT_READY => break,
                WAIT_UNTIL => {
                    wait(Some(w.deadline_ns));
                }
                WAIT_PARK => {
                    // Only the program readies a cell's wait, and no other task runs.
                    if p.is_served() && !crate::cell::quiesce(crate::cell::Scope::Token(token)) {
                        crate::run_stop::stop_static(b"Deadlock");
                    }
                    wait(None);
                }
                _ => crate::run_stop::stop_static(b"Provider"),
            }
        }
        let mut step = provider_callback!(token, Issue, p.issue(request, token));
        loop {
            match step.kind {
                STEP_DONE => return Some(step.outcome),
                STEP_PENDING => {
                    // A call on a served port waits on its server, and no
                    // other task runs to serve it (FAIL-15). The stop leaves
                    // this stack, so the call is settled first (FAIL-17).
                    if p.is_served() {
                        provider_callback!(token, Abort, p.abort(request, token, ABORT_CANCEL));
                        crate::run_stop::stop_static(b"Deadlock");
                    }
                    let deadline = (step.deadline_ns != 0).then_some(step.deadline_ns);
                    if wait(deadline) {
                        step = provider_callback!(token, Resume, p.resume(request, token));
                    } else {
                        return Some(provider_callback!(
                            token,
                            Abort,
                            p.abort(request, token, ABORT_DEADLINE)
                        ));
                    }
                }
                _ => crate::run_stop::stop_static(b"Provider"),
            }
        }
    }
}
