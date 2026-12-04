//! Readying a port's callers and servers once its lock is released.
use super::Port;
use hirsel_rt_kernel::{
    provider::{Outcome, Request},
    tasks,
};
use std::sync::MutexGuard;

pub(super) fn ready_all(tokens: impl IntoIterator<Item = u64>) {
    for token in tokens {
        if token & super::net::detached::DETACHED != 0 {
            super::net::detached::completed(token);
        } else {
            hirsel_rt_kernel::readiness::hirsel_core_ready(token);
        }
    }
}

thread_local! {
    static WAKE: std::cell::Cell<Vec<u64>> = const { std::cell::Cell::new(Vec::new()) };
}

/// Ready every server of `p` after its lock is released (a ready takes the
/// waiter list). The tokens pass through this thread's one reused buffer, so
/// a wake allocates nothing once the buffer holds a port's servers.
pub(super) fn ready_servers(p: MutexGuard<'_, Port>) {
    let mut tokens = WAKE.take();
    tokens.extend(p.servers.iter().map(|&(t, _)| t));
    drop(p);
    ready_all(tokens.drain(..));
    WAKE.set(tokens);
}

/// D: a port operation the scheduler cancelled in I records its cause.
pub(super) unsafe extern "C" fn deliver(
    _: *mut u8,
    request: *mut Request,
    outcome: Outcome,
) -> Outcome {
    // SAFETY: this is the pinned request in its task's delivery callback.
    unsafe { deliver_cancel(request, outcome) }
}

/// # Safety
/// `request` is pinned and delivery is running in its task.
pub(crate) unsafe fn deliver_cancel(request: *mut Request, outcome: Outcome) -> Outcome {
    if outcome.status == 1 {
        // SAFETY: deliver runs in the task, which owns its context.
        unsafe {
            let observed = tasks::check_cancel(tasks::current_context(), (*request).site);
            debug_assert_eq!(observed, 1);
        }
    }
    outcome
}
