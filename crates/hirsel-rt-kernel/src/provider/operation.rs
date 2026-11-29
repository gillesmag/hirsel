//! State of one provider operation while its task is parked.
use super::{Request, STEP_DONE, STEP_PENDING, Step};
use hirsel_core_ids::host_op::{SYNC, SYNC_DIR};

pub trait Issue {
    /// # Safety
    /// The task owns the pinned request and its right to issue this operation.
    unsafe fn issue_parked(&self, request: *mut Request, token: u64) -> Step;
}

/// One provider operation, stored on its task's pinned stack. Each transition
/// owns the right to issue, resume, abort or deliver through this state.
pub struct Operation<P> {
    #[cfg(feature = "prof")]
    pub prof_pending: u64,
    pub provider: P,
    pub request: *mut crate::provider::Request,
    pub token: u64,
    pub state: OperationState,
    /// A parked fiber cannot change its shield or operation kind.
    pub observes_cancel: bool,
    /// The first W answer when the fiber called wait before it parked.
    pub entered: Option<crate::provider::Wait>,
}
#[derive(Clone, Copy)]
pub enum OperationState {
    Waiting,
    ReadyToIssue,
    Issued {
        deadline: u64,
    },
    /// A missing outcome is the unissued operation's cancellation.
    ReadyToDeliver(Option<crate::provider::Outcome>),
}
/// Where an operation that does not finish at once leaves the fast path.
pub enum Start {
    /// No scheduler: the thread waits itself (`alone`).
    Alone,
    /// Its first `wait` answered Until or Park (Some), or, test-only, the
    /// scheduler is to make that call (None).
    Entry(Option<crate::provider::Wait>),
    /// `issue` answered this step, which is not Done.
    Issued(crate::provider::Step),
}
/// Where one step of a parked operation leaves it.
pub enum Next {
    /// It waits for the scheduler's next verdict.
    Park,
    /// It ended: a missing outcome is the unissued operation's cancellation.
    Done(Option<crate::provider::Outcome>),
}
impl<P: Issue + Copy> Operation<P> {
    /// # Safety
    /// The current fiber owns the task's context and the request.
    pub unsafe fn new(
        context: *const crate::Context,
        provider: &P,
        request: *mut crate::provider::Request,
        token: u64,
    ) -> Self {
        Self {
            #[cfg(feature = "prof")]
            prof_pending: 0,
            provider: *provider,
            request,
            token,
            state: OperationState::Waiting,
            // SAFETY: by the contract.
            observes_cancel: unsafe {
                crate::provider::cancellation_point((*request).operation)
                    && (*context).cancel_shield == 0
                    && (*context).finalizing == 0
            },
            entered: None,
        }
    }
    /// The operation's first step off the fast path.
    /// # Safety
    /// The request is pinned; the operation is not yet parked.
    pub unsafe fn begin(&mut self, start: Start) -> Next {
        match start {
            Start::Entry(entered) => {
                self.entered = entered;
                Next::Park
            }
            // SAFETY: forwarded.
            Start::Issued(step) => unsafe { self.advance(Some(step)) },
            Start::Alone => unreachable!("an operation alone never parks"),
        }
    }
    /// One step of a parked operation, from `step` or, with none, from the
    /// scheduler's verdict: both forms (stackful and returnable) take it.
    /// # Safety
    /// The request is pinned; the scheduler has made the task runnable.
    pub unsafe fn advance(&mut self, step: Option<Step>) -> Next {
        // SAFETY: by the contract.
        unsafe {
            let step = match step {
                Some(step) => step,
                None => match self.state {
                    OperationState::ReadyToIssue => {
                        self.provider.issue_parked(self.request, self.token)
                    }
                    OperationState::ReadyToDeliver(outcome) => return Next::Done(outcome),
                    _ => unreachable!("resumed provider operation has no next action"),
                },
            };
            match step.kind {
                STEP_DONE => Next::Done(Some(step.outcome)),
                STEP_PENDING => {
                    // An issued sync is not cancellable (a provider that
                    // parks one, or its replay from a tape). A submitted
                    // foreign call decides the race with cancellation when
                    // its helper takes custody of the pinned frame.
                    if matches!(
                        (*self.request).operation,
                        SYNC | SYNC_DIR | crate::foreign::WAIT_OP
                    ) {
                        self.observes_cancel = false;
                    }
                    self.state = OperationState::Issued {
                        deadline: step.deadline_ns,
                    };
                    Next::Park
                }
                _ => crate::run_stop::stop_static(b"Provider"),
            }
        }
    }
}
