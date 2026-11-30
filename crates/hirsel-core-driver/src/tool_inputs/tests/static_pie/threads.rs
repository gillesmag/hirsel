use std::cell::Cell;
use std::sync::Barrier;
use std::sync::atomic::{AtomicU32, Ordering};

unsafe extern "C" {
    fn enter_thread(id: u32);
    fn leave_thread(id: u32);
}

struct Local(Cell<u32>);
static DROPPED: AtomicU32 = AtomicU32::new(0);
thread_local! { static LOCAL: Local = const { Local(Cell::new(0)) }; }

impl Drop for Local {
    fn drop(&mut self) {
        let bit = 1 << self.0.get();
        assert_eq!(DROPPED.fetch_or(bit, Ordering::SeqCst) & bit, 0);
    }
}

fn enter(id: u32) {
    LOCAL.with(|local| assert_eq!(local.0.replace(id), 0));
    unsafe { enter_thread(id) };
}

fn leave(id: u32) {
    LOCAL.with(|local| assert_eq!(local.0.get(), id));
    unsafe { leave_thread(id) };
}

#[unsafe(no_mangle)]
pub extern "C" fn run_threads() {
    enter(1);
    for first in [2, 4] {
        let barrier = Barrier::new(3);
        std::thread::scope(|workers| {
            let handles = [first, first + 1].map(|id| {
                let barrier = &barrier;
                workers.spawn(move || {
                    enter(id);
                    barrier.wait();
                    leave(id);
                })
            });
            barrier.wait();
            // An explicit join also waits for the worker's TLS destructors.
            for handle in handles {
                handle.join().unwrap();
            }
        });
        assert_eq!(DROPPED.load(Ordering::SeqCst), (1 << (first + 2)) - 4);
    }
    leave(1);
}

#[unsafe(no_mangle)]
pub extern "C" fn verify_all_dropped() {
    assert_eq!(DROPPED.load(Ordering::SeqCst), 0b11_1110);
}
