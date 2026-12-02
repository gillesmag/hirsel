use super::*;
use std::time::{Duration, Instant};

/// Sub-millisecond deadline waits and zero idle wakeups across every live
/// poller backend (epoll timerfd, io_uring EXT_ARG, kqueue EVFILT_TIMER).
#[test]
fn subms_poll_timeout_and_zero_idle_wakeups() {
    #[cfg_attr(not(target_os = "linux"), expect(unused_mut))]
    let mut makers: Vec<fn() -> io::Result<Arc<Poller>>> = vec![Poller::new_readiness];
    #[cfg(target_os = "linux")]
    if kernel_offers_io_uring() {
        makers.push(|| Poller::new_uring_with(ReactorPlan::DEFAULT));
    }

    for make in makers {
        let poller = make().unwrap();
        let backend = poller.reactor();

        let poll_until = |poller: &Poller, target: Duration| -> u64 {
            let start = Instant::now();
            let deadline = start + target;
            loop {
                let left = deadline.saturating_duration_since(Instant::now());
                if left.is_zero() {
                    break;
                }
                if poller.poll(Some(left.as_nanos() as u64)).unwrap().is_some() {
                    break;
                }
            }
            start.elapsed().as_nanos() as u64
        };

        // 1. Sub-millisecond deadline accuracy (200 µs, median overshoot < 500 µs).
        let target_ns = 200_000u64;
        let mut overshoots = Vec::with_capacity(32);
        for _ in 0..32 {
            let elapsed_ns = poll_until(&poller, Duration::from_nanos(target_ns));
            assert!(
                elapsed_ns >= target_ns.saturating_sub(50_000),
                "{backend:?}: poll returned far early: {elapsed_ns} ns < {target_ns} ns"
            );
            overshoots.push(elapsed_ns.saturating_sub(target_ns));
        }
        overshoots.sort_unstable();
        let median = overshoots[overshoots.len() / 2];
        assert!(
            median < 500_000,
            "{backend:?}: median wake overshoot {median} ns >= 500_000 ns ({overshoots:?})"
        );

        // 2. Longer wait (100 ms) keeps sub-ms accuracy (zero duration-scaled slack).
        let long_ns = 100_000_000u64;
        let mut long_overshoots = Vec::with_capacity(3);
        for _ in 0..3 {
            let elapsed_ns = poll_until(&poller, Duration::from_nanos(long_ns));
            long_overshoots.push(elapsed_ns.saturating_sub(long_ns));
        }
        long_overshoots.sort_unstable();
        assert!(
            long_overshoots[1] < 500_000,
            "{backend:?}: 100 ms wake overshoot {} ns >= 500_000 ns ({long_overshoots:?})",
            long_overshoots[1]
        );

        // 3. An early wake cancels the armed deadline so a subsequent idle wait
        // (timeout = None) does not wake spuriously when the cancelled deadline passes.
        let wake_early = poller.clone();
        let waker = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(2));
            wake_early.wake();
            std::thread::sleep(Duration::from_millis(40));
            wake_early.wake();
        });
        let first = Instant::now();
        while poller.poll(Some(10_000_000)).unwrap().is_none() {}
        assert!(
            first.elapsed() < Duration::from_millis(25),
            "{backend:?}: early wake took {:?}",
            first.elapsed()
        );
        let idle_start = Instant::now();
        while poller.poll(None).unwrap().is_none() {}
        let idle_elapsed = idle_start.elapsed();
        waker.join().unwrap();
        assert!(
            idle_elapsed >= Duration::from_millis(25),
            "{backend:?}: cancelled timer leaked into idle wait ({idle_elapsed:?})"
        );
    }
}
