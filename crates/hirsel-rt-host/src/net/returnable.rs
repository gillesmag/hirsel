//! Socket calls whose waiting state outlives the worker turn.
#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unreachable
)]
use super::*;
use hirsel_rt_kernel::tasks::NetHome;

// The task frame reserves exactly one owned request for a parked call.
const _: () = assert!(
    size_of::<OwnedNet>() == size_of::<NetHome>()
        && align_of::<OwnedNet>() == align_of::<NetHome>()
        && !std::mem::needs_drop::<OwnedNet>()
);

/// The returnable form of `owned_op`, for a wait the compiler proved is an
/// owned boundary: every frame up to the task's root is represented in its
/// frame record, and `word` is the calling frame's resume word there. A
/// fresh call (`*word == 0`) issues as `owned_op` does; if the operation
/// parks it sets the word, and the caller returns through its represented
/// frames with the dummy outcome. Called again with the word set, after the
/// scheduler made the task runnable, it continues the same operation:
/// nothing is moved, admitted, polled or debited twice.
/// # Safety
/// As `owned_op`; `word` lives in the current task's frame record, and a
/// resume passes the operands the parked call passed.
#[allow(clippy::too_many_arguments)]
unsafe fn returnable_op(
    context: *mut Context,
    word: *mut u64,
    op: u8,
    key: u64,
    operand: *mut Buffer,
    send_tail: *const Buffer,
    max_receive: u64,
    until_kind: u8,
    clock: u64,
    deadline_ns: u64,
    site: u64,
) -> Outcome {
    unsafe {
        let this: *mut OwnedNet =
            hirsel_rt_kernel::tasks::held_network(&*context, *word == 0).cast();
        let outcome = if *word == 0 {
            if let Err(outcome) = OwnedNet::init(
                this,
                context,
                op,
                key,
                operand,
                send_tail,
                max_receive,
                until_kind,
                clock,
                deadline_ns,
                site,
            ) {
                hirsel_rt_kernel::tasks::finish_wait();
                return outcome.outcome();
            }
            crate::provider::returnable(context, &(*this).provider, &raw mut (*this).request)
        } else {
            hirsel_rt_kernel::tasks::resume_returnable(context)
        };
        match outcome {
            Some(outcome) => {
                *word = 0;
                // Only an accept reads the routing, and it is never returnable.
                let delivered =
                    OwnedNet::finish(this, context, operand, Routing::default(), outcome);
                hirsel_rt_kernel::tasks::finish_wait();
                delivered.outcome()
            }
            None => {
                *word = 1;
                Outcome::default()
            }
        }
    }
}
/// # Safety
/// As `hirsel_core_host_recv_bounded`; `word` as `returnable_op`.
#[allow(clippy::too_many_arguments)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_host_recv_bounded_rec(
    context: *mut Context,
    word: *mut u64,
    key: u64,
    operand: *mut Buffer,
    max_receive: u64,
    until_kind: u8,
    clock: u64,
    deadline_ns: u64,
    site: u64,
) -> Outcome {
    unsafe {
        returnable_op(
            context,
            word,
            RECV_BOUNDED,
            key,
            operand,
            ptr::null(),
            max_receive,
            until_kind,
            clock,
            deadline_ns,
            site,
        )
    }
}
/// # Safety
/// As `hirsel_core_host_recv_ready`; `word` as `returnable_op`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_host_recv_ready_rec(
    context: *mut Context,
    word: *mut u64,
    key: u64,
    until_kind: u8,
    clock: u64,
    deadline_ns: u64,
    site: u64,
) -> Outcome {
    unsafe {
        returnable_op(
            context,
            word,
            RECV_READY,
            key,
            ptr::null_mut(),
            ptr::null(),
            0,
            until_kind,
            clock,
            deadline_ns,
            site,
        )
    }
}
/// # Safety
/// As `hirsel_core_host_send_pair`; `word` as `returnable_op`.
#[allow(clippy::too_many_arguments)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_host_send_pair_rec(
    context: *mut Context,
    word: *mut u64,
    key: u64,
    prefix: *const Buffer,
    tail: *const Buffer,
    until_kind: u8,
    clock: u64,
    deadline_ns: u64,
    site: u64,
) -> Outcome {
    unsafe {
        returnable_op(
            context,
            word,
            SEND_PAIR,
            key,
            prefix.cast_mut(),
            tail,
            0,
            until_kind,
            clock,
            deadline_ns,
            site,
        )
    }
}
