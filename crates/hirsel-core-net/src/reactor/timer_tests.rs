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
        let tokens = |events: &PollEvents<'_>| -> Vec<u64> {
            events.0[..events.1].iter().map(|e| e.token()).collect()
        };

        // 1. A 200 µs deadline is never early and is not rounded up to a
        // coarser tick or slack. Load only delays a wake, so the fastest of
        // 32 waits measures the backend's own floor: a millisecond tick puts
        // every one of them at least 800 µs late.
        let target = Duration::from_micros(200);
        let mut fastest = Duration::MAX;
        for _ in 0..32 {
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
            let elapsed = start.elapsed();
            assert!(
                elapsed + Duration::from_micros(50) >= target,
                "{backend:?}: poll returned far early: {elapsed:?} < {target:?}"
            );
            fastest = fastest.min(elapsed - target.min(elapsed));
        }
        assert!(
            fastest < Duration::from_micros(500),
            "{backend:?}: every 200 µs wait overshot by at least {fastest:?}"
        );

        // 2. A wake ends a timed wait long before its deadline: the turn
        // reports the wake, which a deadline expiry never does.
        let wake_early = poller.clone();
        let waker = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(2));
            wake_early.wake();
        });
        let events = loop {
            if let Some(events) = poller.poll(Some(60_000_000_000)).unwrap() {
                break events;
            }
        };
        assert_eq!(
            tokens(&events),
            [WAKE],
            "{backend:?}: timed wait ended without the wake"
        );
        drop(events);
        waker.join().unwrap();

        // 3. The deadline a wake cut short never surfaces once its time
        // passes, so a later idle wait cannot be woken by it.
        poller.wake();
        let events = poller.poll(Some(10_000_000)).unwrap().unwrap();
        assert_eq!(
            tokens(&events),
            [WAKE],
            "{backend:?}: pending wake not reported"
        );
        drop(events);
        std::thread::sleep(Duration::from_millis(20));
        let events = poller.poll(Some(0)).unwrap().unwrap();
        assert_eq!(
            tokens(&events),
            [0u64; 0],
            "{backend:?}: cancelled deadline woke a later turn"
        );
    }
}

/// A refused timer arm comes back as an `EV_ERROR` event under the timer's
/// own filter and identity; it is the kernel's errno, never an expiry.
#[cfg(target_vendor = "apple")]
#[test]
fn a_refused_timer_arm_decodes_to_its_error() {
    use crate::reactor::kqueue::{Returned, TIMER_IDENT, decode};
    let timer = |flags, data| libc::kevent {
        ident: TIMER_IDENT,
        filter: libc::EVFILT_TIMER,
        flags,
        fflags: 0,
        data,
        udata: std::ptr::null_mut(),
    };
    let refused = decode(&timer(libc::EV_ERROR, libc::EINVAL as isize)).unwrap_err();
    assert_eq!(refused.raw_os_error(), Some(libc::EINVAL));
    assert_eq!(decode(&timer(0, 1)).unwrap(), Returned::Expired);
}
