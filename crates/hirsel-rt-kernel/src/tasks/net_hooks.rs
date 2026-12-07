//! What the socket operations reach of the running task's run.
use super::*;

/// NET-20: the running task's run's shared receives; null outside a task.
pub fn shared_receives() -> *mut crate::tasks::shared_receives::Slot {
    let task = crate::tasks::current_task();
    if task.is_null() {
        return ptr::null_mut();
    }
    // SAFETY: a running task pins its run.
    unsafe { &raw mut (*(*task).run).shared }
}
/// NET-20: the running task's run's wake, for a completion a served
/// socket's server reports from its own thread.
pub fn run_readies() -> Option<crate::readiness::Readies> {
    let task = crate::tasks::current_task();
    // SAFETY: a running task pins its run.
    unsafe { task.as_ref().map(|task| (*task.run).readies.clone()) }
}
/// The running task's recording, if it has one.
#[cfg(feature = "record")]
pub fn current_group() -> Option<Group> {
    let task = crate::tasks::current_task();
    // SAFETY: a running task is pinned.
    unsafe { task.as_ref().and_then(|task| task.running.group) }
}
/// Give the running task's run, or a lone waiter, the poller of its sockets.
pub fn attach_net(
    sockets: *mut hirsel_rt_reactor::Sockets,
    poller: Arc<hirsel_rt_reactor::Poller>,
) {
    let mut task = crate::tasks::current_task();
    if task.is_null() {
        task = CALLBACK_TASK.get();
    }
    if task.is_null() {
        alone_waiter().set_thread_poller(Some(poller));
    } else {
        // SAFETY: the callback or task pins the scheduler and its registry.
        unsafe { (*(*task).run).set_net(sockets, poller) };
    }
}
