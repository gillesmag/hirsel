//! What the socket operations reach of the running task's run.
use super::*;

/// NET-20: the running task's run's shared receives; null outside a task.
pub(crate) fn shared_receives() -> *mut hirsel_rt_kernel::tasks::shared_receives::Slot {
    let task = crate::tasks::current_task();
    if task.is_null() {
        return ptr::null_mut();
    }
    // SAFETY: a running task pins its run.
    unsafe { &raw mut (*(*task).run).shared }
}
/// The running task's recording, if it has one.
#[cfg(feature = "record")]
pub(crate) fn current_group() -> Option<Group> {
    let task = crate::tasks::current_task();
    // SAFETY: a running task is pinned.
    unsafe { task.as_ref().and_then(|task| task.running.group) }
}
/// Give the running task's run, or a lone waiter, the poller of its sockets.
pub(crate) fn attach_net(
    sockets: *mut hirsel_core_net::Sockets,
    poller: Arc<hirsel_core_net::Poller>,
) {
    let mut task = crate::tasks::current_task();
    if task.is_null() {
        task = CALLBACK_TASK.get();
    }
    if task.is_null() {
        *alone_waiter().net.lock().unwrap_or_else(|e| e.into_inner()) = Some(poller);
    } else {
        // SAFETY: the callback or task pins the scheduler and its registry.
        unsafe { (*(*task).run).set_net(sockets, poller) };
    }
}
