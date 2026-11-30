//! Single publications hand the turn from root to helper and back on the
//! sender's worker. With two ready helpers, a spare must take the surplus.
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
