//! A `PLACES_CALL` row's state and its steps: a management request, a numbered issue or
//! link open written once and answered later, or a receive or accept parked on this run.
use super::{
    Completion, Designation, OK, OPERATIONS, Operations, UNAVAILABLE, carrier, link, wire,
};
use hirsel_core_ids::launch::exchange;
use hirsel_rt_kernel::{
    process::View,
    provider::{Outcome, Request, STEP_PENDING, Step},
};
use std::{num::NonZeroU64, sync::Arc, time::Instant};

/// What a call writes: a management request, a numbered issue or link open whose id is
/// minted when it is queued, or nothing: a receive or accept that waits on this run.
pub(super) enum Outgoing {
    Management(Vec<u8>),
    Numbered {
        slot: u64,
        timeout_ms: u32,
        child: Option<(bool, [u8; 41])>,
        argument: Vec<u8>,
        end: Instant,
    },
    Link {
        policy: exchange::LinkPolicy,
        birth: [u8; 41],
        base: Vec<u8>,
        tail: Vec<u8>,
        end: Instant,
    },
    Send(Arc<carrier::Endpoint>, View),
    Recv(Arc<carrier::Endpoint>),
    Accept,
}

/// A send, receive or accept: woken by space, a frame, an offer or a close, then it tries again.
#[derive(Clone)]
pub(super) enum Parked {
    Send(Arc<carrier::Endpoint>),
    Recv(Arc<carrier::Endpoint>),
    Accept,
}

/// The provider row's call state, pinned by the caller until delivery or abort.
pub(super) struct Call {
    pub(super) operations: &'static Operations,
    outgoing: Option<Outgoing>,
    pub(super) reply: Vec<u8>,
    /// The caller's frame a send borrows until the outbound queue has room for its copy.
    send_frame: Option<View>,
    /// The frame a receive took; its bytes stay in the inbound room until it drops.
    pub(super) received: Option<carrier::Frame>,
    pub(super) pending: Option<(Arc<Completion>, Option<NonZeroU64>)>,
    parked: Option<Parked>,
    /// The descriptor a Tier 1 link answer carried.
    pub(super) carried: Option<std::os::fd::OwnedFd>,
    /// The offer an accept took.
    pub(super) accepted: Option<link::Offered>,
}

impl Call {
    pub(super) fn new(outgoing: Outgoing) -> Self {
        Self {
            operations: &OPERATIONS,
            outgoing: Some(outgoing),
            reply: Vec::new(),
            send_frame: None,
            received: None,
            pending: None,
            parked: None,
            carried: None,
            accepted: None,
        }
    }
}

/// The OS provider's issue of `PLACES_CALL`, on the host stack.
///
/// # Safety
/// As for [`step`].
pub(super) unsafe fn issue_call(row: &mut Request, token: u64) -> Step {
    hirsel_rt_kernel::tasks::on_host_stack(
        false,
        #[cfg(feature = "prof")]
        row.site,
        || unsafe { step_call(row, token, true) },
    )
}

/// The OS provider's step for `PLACES_CALL`.
///
/// # Safety
/// The adapter pins the row's Call and designation until delivery or abort.
pub(super) unsafe fn step_call(row: &mut Request, token: u64, first: bool) -> Step {
    let call = unsafe { &mut *row.path.cast_mut().cast::<Call>() };
    let designation = unsafe { &*(row.handle as *const Designation) };
    if first {
        match call.outgoing.take() {
            Some(Outgoing::Send(end, frame)) => {
                call.send_frame = Some(frame);
                call.parked = Some(Parked::Send(end));
            }
            Some(Outgoing::Recv(end)) => call.parked = Some(Parked::Recv(end)),
            Some(Outgoing::Accept) => call.parked = Some(Parked::Accept),
            outgoing => call.outgoing = outgoing,
        }
    }
    if let Some(parked) = call.parked.clone() {
        return step_parked(call, designation, parked, token);
    }
    let answer = if first {
        let completion = Completion::new();
        let waiter = link::Waiter {
            completion: completion.clone(),
            token,
        };
        let link = &designation.service.link;
        let queued = match call.outgoing.take() {
            Some(Outgoing::Management(frame)) => link.manage(frame, waiter).map(|()| None),
            Some(Outgoing::Numbered {
                slot,
                timeout_ms,
                child,
                argument,
                end,
            }) => {
                let target = match &child {
                    None => exchange::Target::Hub,
                    Some((wake, birth)) => exchange::Target::Child { wake: *wake, birth },
                };
                let issue = link::Issue {
                    message: exchange::Message::Issue {
                        slot,
                        timeout_ms,
                        target,
                        argument: &argument,
                    },
                    end,
                };
                link.issue(issue, waiter).map(Some)
            }
            Some(Outgoing::Link {
                policy,
                birth,
                base,
                tail,
                end,
            }) => {
                let issue = link::Issue {
                    message: exchange::Message::Link {
                        policy,
                        timeout_ms: exchange::MAX_TIMEOUT_MS,
                        birth: &birth,
                        base: &base,
                        tail: &tail,
                    },
                    end,
                };
                link.issue(issue, waiter).map(Some)
            }
            Some(Outgoing::Send(..) | Outgoing::Recv(_) | Outgoing::Accept) | None => {
                Err(UNAVAILABLE)
            }
        };
        match queued {
            Ok(id) => {
                call.pending = Some((completion, id));
                None
            }
            Err(tag) => {
                completion
                    .0
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .0
                    .take();
                Some((tag, Vec::new()))
            }
        }
    } else {
        #[expect(
            clippy::unwrap_used,
            reason = "a later step follows the first, which set pending"
        )]
        let (pending, _) = call.pending.as_ref().unwrap();
        let answer = pending
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .1
            .take();
        call.carried = pending
            .1
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        answer
    };
    match answer {
        Some((tag, reply)) => {
            call.reply = reply;
            call.pending = None;
            Step {
                outcome: Outcome {
                    value: u64::from(tag),
                    ..Outcome::default()
                },
                ..Step::default()
            }
        }
        None => Step {
            kind: STEP_PENDING,
            ..Step::default()
        },
    }
}

/// Take a frame or an offer, or park until one arrives or the carrier closes. A wake
/// hands nothing over, so a stop between the wake and this step loses nothing.
fn step_parked(call: &mut Call, designation: &Designation, parked: Parked, token: u64) -> Step {
    let completion = Completion::new();
    let waiter = || link::Waiter {
        completion: completion.clone(),
        token,
    };
    let done = |value: u8| Step {
        outcome: Outcome {
            value: u64::from(value),
            ..Outcome::default()
        },
        ..Step::default()
    };
    let taken = match parked {
        Parked::Send(end) => {
            let Some(frame) = call.send_frame else {
                call.parked = None;
                call.pending = None;
                return done(wire::GONE);
            };
            // SAFETY: the sending task lends its frame until this op retires or aborts.
            let frame = unsafe { wire::bytes(&raw const frame) };
            match end.outbound.push_or_park(frame, waiter) {
                carrier::Pushed::Queued => {
                    call.send_frame = None;
                    Some(OK)
                }
                carrier::Pushed::Closed => Some(wire::GONE),
                carrier::Pushed::Busy => Some(wire::BUSY),
                carrier::Pushed::TooLarge => Some(wire::TOO_LARGE),
                carrier::Pushed::Parked => None,
            }
        }
        Parked::Recv(end) => match end.inbound.take(waiter) {
            carrier::Taken::Frame(frame) => {
                call.received = Some(frame);
                Some(OK)
            }
            carrier::Taken::Closed => Some(wire::GONE),
            carrier::Taken::Busy => Some(wire::BUSY),
            carrier::Taken::Parked => None,
        },
        Parked::Accept => match designation.service.link.accept(waiter) {
            link::Accepted::Offer(offer) => {
                call.accepted = Some(offer);
                Some(OK)
            }
            link::Accepted::Closed => Some(wire::GONE),
            link::Accepted::Busy => Some(wire::BUSY),
            link::Accepted::Parked => None,
        },
    };
    match taken {
        Some(value) => {
            call.parked = None;
            call.pending = None;
            done(value)
        }
        None => {
            call.pending = Some((completion, None));
            Step {
                kind: STEP_PENDING,
                ..Step::default()
            }
        }
    }
}

/// Stop waiting. A numbered call that left is cancelled on the wire; a parked receive
/// or accept leaves its frames and offers queued.
///
/// # Safety
/// As for [`step`].
pub(super) unsafe fn abort_call(row: &mut Request) -> Outcome {
    let call = unsafe { &mut *row.path.cast_mut().cast::<Call>() };
    if let Some(parked) = call.parked.take() {
        let designation = unsafe { &*(row.handle as *const Designation) };
        call.send_frame = None;
        if let Some((pending, _)) = call.pending.take() {
            match parked {
                Parked::Send(end) => end.outbound.unpark_send(&pending),
                Parked::Recv(end) => end.inbound.unpark(&pending),
                Parked::Accept => designation.service.link.unpark_accept(&pending),
            }
            pending
                .0
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .0
                .take();
        }
        return Outcome::CANCELLED;
    }
    if let Some((pending, id)) = call.pending.take() {
        pending
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .0
            .take();
        let designation = unsafe { &*(row.handle as *const Designation) };
        if let Some(id) = id {
            designation.service.link.cancel(id);
        } else {
            designation.service.link.cancel_management(&pending);
        }
    }
    Outcome::CANCELLED
}
