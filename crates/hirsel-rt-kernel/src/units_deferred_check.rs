//! Single publications hand the turn from root to helper and back on the
//! sender's worker. With two ready helpers, a spare must take the surplus. A
//! unit woken behind a sender that keeps computing still reaches a worker.
use super::*;

static SENDER: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
static WRITES: AtomicU64 = AtomicU64::new(0);

fn same_worker_without_wake() {
    assert_eq!(super::super::worker_ix(), SENDER.load(Ordering::Relaxed));
    assert_eq!(lock().kernel.wake_writes, WRITES.load(Ordering::Relaxed));
}

pub(super) const CASE: Case = Case {
    name: "deferred_sender_wakes_parked_worker_for_surplus",
    workers: 2,
    units: 3,
    body: |id| {
        match id {
            0 => {
                while !(1..=2).all(|id| unit_raw(id).unwrap().phase() == super::super::PARKED) {
                    sleep_until(now() + 5_000);
                }
                // Both helpers are parked. Let the spare worker complete its
                // search and enter the simulated kernel before publishing.
                while !lock()
                    .threads
                    .iter()
                    .any(|t| matches!(t.wait, Wait::Epoll(_, _)))
                {
                    let _ = now();
                }
                SENDER.store(super::super::worker_ix(), Ordering::Relaxed);
                WRITES.store(lock().kernel.wake_writes, Ordering::Relaxed);
                FLAG[0].store(true, Ordering::SeqCst);
                wake_id(1);
                wait_flag(1);
                same_worker_without_wake();
                served(2, "helper readied its sender on the same worker");

                let before = lock().kernel.wake_writes;
                FLAG[2].store(true, Ordering::SeqCst);
                wake_id(1);
                wake_id(2);
                assert_eq!(
                    lock().kernel.wake_writes,
                    before,
                    "sender still holds its turn"
                );
                // The sender cannot run either helper on this guest stack.
                wait_flag(3);
                served(1, "blocked sender received the other worker's completion");
            }
            1 => {
                wait_flag(0);
                same_worker_without_wake();
                served(3, "root readied a single helper on its worker");
                FLAG[1].store(true, Ordering::SeqCst);
                wake_id(0);
                wait_flag(2);
                FLAG[3].store(true, Ordering::SeqCst);
                wake_id(0);
                served(0, "surplus helper ran on a worker");
            }
            _ => {
                wait_flag(2);
                host_block();
            }
        }
        0
    },
    producers: &[],
    goals: 0b1111,
    params: |_| {},
    pct: None,
};

// A unit woken behind a running sender. Unit 0 wakes unit 1 into
// its worker's private slot and keeps computing past a whole slice
// (a Runner call's frame waited up to SLICE_NS behind its
// sender). Unit 1 must reach a worker within WOKEN_BOUND_NS of the
// wake, not when the sender's slice ends.
pub(super) const WOKEN: Case = Case {
    name: "woken_unit_behind_running_sender",
    workers: 2,
    units: 2,
    body: |id| {
        if id == 0 {
            compute_until(t0() + param(0));
            WOKE_AT.store(now(), Ordering::Relaxed);
            FLAG[0].store(true, Ordering::SeqCst);
            wake_id(1);
            compute_until(now() + param(1));
        } else {
            wait_flag(0);
            let waited = now() - WOKE_AT.load(Ordering::Relaxed);
            assert!(
                waited <= WOKEN_BOUND_NS,
                "unit 1 waited {waited} ns behind its running sender"
            );
            served(0, "woken unit ran while its sender computed");
        }
        0
    },
    producers: &[],
    goals: 0b1,
    params: |r| {
        PARAM[0].store(r(2_000, 20_000), Ordering::Relaxed); // unit 0 wakes unit 1
        PARAM[1].store(r(520_000, 600_000), Ordering::Relaxed); // then computes past a slice
    },
    pct: None,
};

/// When unit 0 of `woken_unit_behind_running_sender` woke unit 1.
static WOKE_AT: AtomicU64 = AtomicU64::new(0);
/// The longest a woken unit may wait behind its running sender: the private
/// slot's grace, a worker's wake and its steal, with room to spare; a tenth
/// of SLICE_NS.
const WOKEN_BOUND_NS: u64 = 50_000;
