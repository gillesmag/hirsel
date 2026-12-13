//! Outside work completed by a helper thread, through the unit's real
//! `Outside` and waiter: the issuing unit runs again, and the end of its
//! outside work wakes its idle wait.
use super::*;
use crate::{readiness::Readies, unit::current_key};

/// Name the object at `x` in the trace (one made during the run).
fn name_object<T>(x: *const T, s: &str) {
    lock()
        .ranges
        .push((x as usize, x as usize + size_of::<T>(), s.to_string()));
}

/// An outside thread's wait for a flag, rechecked every 300 ns of modelled
/// time (a condition-variable wait with a short poll).
fn producer_wait_flag(f: usize) {
    while !FLAG[f].load(Ordering::SeqCst) {
        sleep_producer(now() + 300);
    }
}

/// The requeue case's outside work: its ready token and the issuing unit's
/// `Outside`, handed to the helper (not a pool object, so not a scheduling
/// point).
const SYNC_TOKEN: u64 = 0x5ec0;
static SYNC_OUTSIDE: std::sync::atomic::AtomicPtr<crate::tasks::Outside> =
    std::sync::atomic::AtomicPtr::new(std::ptr::null_mut());

/// The helper's completion of the outside work its unit handed over: push the
/// ready, then release the unit's outside count.
fn complete_outside() {
    let outside = SYNC_OUTSIDE.swap(std::ptr::null_mut(), Ordering::SeqCst);
    // SAFETY: the unit published this box once, and only the helper takes it.
    unsafe { Box::from_raw(outside) }.complete(SYNC_TOKEN);
}

// 3. Requeue without notification.
// Unit 0 wakes unit 1, hands outside work to a helper thread (not a
// worker) and waits for it; the helper finishes a few microseconds later
// and completes it through the real completion path (the unit's
// `Outside`, its waiter, the pool wake). Unit 1 blocks in a host write
// that never returns (stalled standard output). Unit 0 must run again.
pub(super) const REQUEUE: Case = Case {
    name: "requeue_without_notification",
    workers: 2,
    units: 2,
    body: |id| {
        match id {
            0 => {
                compute_until(t0() + param(0));
                FLAG[0].store(true, Ordering::SeqCst);
                wake_id(1);
                // Hand over the unit's outside-work count.
                let readies = Readies::for_unit(current_key());
                let outside = crate::tasks::Outside::for_readies(readies.clone());
                name_object(std::ptr::from_ref(&*readies), "unit 0 waiter");
                SYNC_OUTSIDE.store(Box::into_raw(Box::new(outside)), Ordering::SeqCst);
                FLAG[2].store(true, Ordering::SeqCst);
                // Wait as the task scheduler's block does: take the
                // ready, else park.
                while !readies.take_for_test(SYNC_TOKEN) {
                    unit_park(None);
                }
                served(0, "unit 0 ran after its outside work completed");
            }
            _ => {
                wait_flag(0);
                host_block();
            }
        }
        0
    },
    producers: &[("helper", || {
        producer_wait_flag(2);
        sleep_producer(now() + param(1));
        complete_outside();
    })],
    goals: 0b1,
    params: |r| {
        PARAM[0].store(r(30_000, 100_000), Ordering::Relaxed); // unit 0 computes first
        // The helper's sync time. The race window is the few steps between
        // unit 0's take of its ready and its park; with 0-2 us it was hit
        // 1 in 2000 schedules with the fix undone, with 0-400 ns 7 in 1000.
        PARAM[1].store(r(0, 400), Ordering::Relaxed);
    },
    pct: None,
};

// 3b. Quiescence after outside work. Unit 0 hands
// outside work to a helper, takes its ready, then decides quiescence as the
// task scheduler's idle does: while outside work is counted it parks,
// and once none is it may stop with Deadlock or wake its idle waits.
// The helper pushes the ready before it drops the count, so the unit
// can take the ready and park while the count is still one. The drop
// to zero must wake it, or the run waits for ever with nothing to come.
pub(super) const OUTSIDE_END: Case = Case {
    name: "outside_end_wakes_waiter",
    workers: 1,
    units: 1,
    body: |_| {
        let readies = Readies::for_unit(current_key());
        let outside = crate::tasks::Outside::for_readies(readies.clone());
        name_object(std::ptr::from_ref(&*readies), "unit 0 waiter");
        SYNC_OUTSIDE.store(Box::into_raw(Box::new(outside)), Ordering::SeqCst);
        FLAG[2].store(true, Ordering::SeqCst);
        while !readies.take_for_test(SYNC_TOKEN) {
            unit_park(None);
        }
        while readies.has_outside() {
            unit_park(None);
        }
        served(0, "unit 0 saw its outside work end");
        0
    },
    producers: &[("helper", || {
        producer_wait_flag(2);
        sleep_producer(now() + param(0));
        complete_outside();
    })],
    goals: 0b1,
    params: |r| {
        // The helper's sync time; the window is between its push and
        // its count drop, whatever the sync took.
        PARAM[0].store(r(0, 400), Ordering::Relaxed);
    },
    pct: None,
};
