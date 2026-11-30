//! A sender publishes two helpers then parks. Its worker runs the private
//! helper, which blocks in the host. The other worker must take the first.
use super::*;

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
                let before = lock().kernel.wake_writes;
                FLAG[0].store(true, Ordering::SeqCst);
                wake_id(1);
                wake_id(2);
                assert_eq!(
                    lock().kernel.wake_writes,
                    before,
                    "sender still holds its turn"
                );
                // The sender cannot run either helper on this guest stack.
                wait_flag(1);
                served(1, "blocked sender received the other worker's completion");
            }
            1 => {
                wait_flag(0);
                FLAG[1].store(true, Ordering::SeqCst);
                wake_id(0);
                served(0, "surplus helper ran on a worker");
            }
            _ => {
                wait_flag(0);
                host_block();
            }
        }
        0
    },
    producers: &[],
    goals: 0b11,
    params: |_| {},
    pct: None,
};
