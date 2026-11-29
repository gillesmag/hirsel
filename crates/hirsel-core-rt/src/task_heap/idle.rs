use hirsel_rt_kernel::task_heap::{RELEASE_DELAY_MS, has_retaining};
/// The poll timeout for a worker about to wait `timeout` ms (-1: no limit), and the
/// time after which a wait that finds nothing releases retained pages and stacks.
pub(crate) fn idle_wait(timeout: i32, warm_stacks: bool) -> (i32, Option<u64>) {
    if !(warm_stacks || has_retaining() || hirsel_rt_kernel::fiber::stock::surplus())
        || (0..=RELEASE_DELAY_MS).contains(&timeout)
    {
        (timeout, None)
    } else {
        let due =
            hirsel_rt_kernel::tasks::clock::monotonic_ns() + RELEASE_DELAY_MS as u64 * 1_000_000;
        (RELEASE_DELAY_MS, Some(due))
    }
}
