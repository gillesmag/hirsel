use hirsel_rt_kernel::Joined;
use hirsel_rt_kernel::host::park::Parker;
use hirsel_rt_kernel::tasks::clock::monotonic_ns;
use std::{sync::Arc, sync::mpsc, thread, time::Duration};

/// The scheduler's one timed park sleeps to its deadline (a park that returns
/// at once busy-loops the idle scheduler; one that ignores its deadline never
/// fires a timer), returns early for an unpark, and keeps an unpark made
/// before it parks.
#[test]
fn timed_park_waits_for_its_deadline_or_an_earlier_unpark() {
    const MS: u64 = 1_000_000;
    let parker = Arc::new(Parker::new());
    // A guard unpark turns a park that ignores its deadline into a red, not a hang.
    let (parked, guard) = {
        let (done, parked) = mpsc::channel::<()>();
        let parker = parker.clone();
        let guard = thread::spawn(move || {
            if parked.recv_timeout(Duration::from_secs(2)).is_err() {
                parker.unpark();
            }
        });
        (done, guard)
    };
    let deadline = monotonic_ns() + 30 * MS;
    parker.park(Some(deadline));
    let woke = monotonic_ns();
    parked.send(()).unwrap();
    guard.joined();
    assert!(woke >= deadline, "returned {} ns early", deadline - woke);
    assert!(woke < deadline + 1_000 * MS, "ignored its deadline");

    let waker = {
        let parker = parker.clone();
        thread::spawn(move || {
            thread::sleep(Duration::from_millis(10));
            parker.unpark();
        })
    };
    let started = monotonic_ns();
    parker.park(Some(started + 60_000 * MS));
    waker.joined();
    assert!(monotonic_ns() < started + 5_000 * MS, "missed the unpark");

    parker.unpark();
    let started = monotonic_ns();
    parker.park(None);
    assert!(
        monotonic_ns() < started + 1_000 * MS,
        "lost the early unpark"
    );
}
