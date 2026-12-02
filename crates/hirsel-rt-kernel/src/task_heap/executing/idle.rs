use crate::task_heap::{RELEASE_DELAY_MS, has_retaining};

const RELEASE_DELAY_NS: u64 = RELEASE_DELAY_MS as u64 * 1_000_000;

/// The poll timeout for a worker about to wait `timeout_ns` (None: no limit), and the
/// time after which a wait that finds nothing releases retained pages and stacks.
pub fn idle_wait(timeout_ns: Option<u64>, warm_stacks: bool) -> (Option<u64>, Option<u64>) {
    if !(warm_stacks || has_retaining() || crate::fiber::stock::surplus())
        || timeout_ns.is_some_and(|ns| ns <= RELEASE_DELAY_NS)
    {
        (timeout_ns, None)
    } else {
        let due = crate::tasks::clock::monotonic_ns().saturating_add(RELEASE_DELAY_NS);
        (Some(RELEASE_DELAY_NS), Some(due))
    }
}
