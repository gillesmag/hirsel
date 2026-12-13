use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicU64, Ordering};
pub(super) struct Counting;
pub(crate) static ALLOCS: AtomicU64 = AtomicU64::new(0);
// SAFETY: forwarding allocator. The counter never allocates.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        ALLOCS.fetch_add(1, Ordering::Relaxed);
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, p: *mut u8, layout: Layout) {
        unsafe { System.dealloc(p, layout) }
    }
}

use super::proof::{Fixture, module, root};
use super::*;
use hirsel_core_contained::wasmtime::{Caller, Module as Guest, TypedFunc};
use hirsel_core_layout::contained_witness::NUMERIC;
use std::{
    hint::black_box,
    task::{Context as PollContext, Poll, Waker},
    time::Instant,
};

const BUDGET: u64 = 50000;
const GRANT: u64 = 16 * BUDGET + 1;
#[derive(Default)]
struct Work {
    allocate: bool,
    checksum: u64,
    cursor: usize,
}

trait Page {
    fn round_trip(&mut self, at: usize, word: [u8; 8]) -> [u8; 8];
}
impl Page for &mut [u8] {
    fn round_trip(&mut self, at: usize, word: [u8; 8]) -> [u8; 8] {
        let slot: &mut [u8; 8] = (&mut self[at..at + 8]).try_into().unwrap();
        *slot = word;
        *black_box(slot)
    }
}
impl Page for continuation::GuestMemory<'_> {
    fn round_trip(&mut self, at: usize, word: [u8; 8]) -> [u8; 8] {
        self.write(at, &word).unwrap();
        black_box(self).read(at).unwrap()
    }
}

impl Work {
    #[inline(never)]
    fn invoke(&mut self, word: u32, mut bytes: impl Page) -> u32 {
        if self.allocate {
            let at = self.cursor;
            self.cursor = at.checked_add(8).unwrap();
            let value = u64::from_le_bytes(bytes.round_trip(at, u64::from(word).to_le_bytes()));
            assert_eq!(self.cursor, at + 8);
            self.cursor = at;
            self.checksum += value;
        } else {
            self.checksum += u64::from(word);
        }
        word
    }
}

struct Control {
    work: Work,
    memory: Option<Memory>,
    state: State,
}

impl continuation::Owner for Control {
    type Charges = Charges;
    fn charges(&mut self) -> &mut Charges {
        &mut self.state.charges
    }
    fn exchange(&self) -> &continuation::Exchange {
        &self.state.exchange
    }
}

fn ready<R>(future: impl Future<Output = Result<R, Error>>) -> R {
    let mut future = std::pin::pin!(future);
    let mut cx = PollContext::from_waker(Waker::noop());
    match future.as_mut().poll(&mut cx) {
        Poll::Ready(r) => r.unwrap(),
        Poll::Pending => panic!("scalar segments must fit one granule"),
    }
}

unsafe fn control(ctx: *mut Context, guest: &Guest) -> (Store<Control>, TypedFunc<i32, i32>) {
    let mut linker = Linker::new(guest.engine());
    linker
        .func_wrap(
            "env",
            "echo",
            |mut caller: Caller<'_, Control>, word: i32| -> Result<i32, Error> {
                let left = caller.get_fuel()?;
                let memory = caller.data().memory.unwrap();
                let (bytes, control) = memory.data_and_store_mut(&mut caller);
                let host = if control.work.allocate { 3 } else { 1 };
                let result = control.work.invoke(word as u32, bytes);
                // No other spender in the control. Paid rounding credit makes
                // the next grant exactly L minus 16 per charged host step.
                caller.set_fuel(left.checked_sub(host * 16).unwrap())?;
                Ok(result as i32)
            },
        )
        .unwrap();
    let mut store = Store::new(
        guest.engine(),
        Control {
            work: Work::default(),
            memory: None,
            state: State::default(),
        },
    );
    store.limiter_async(|s| &mut s.state);
    store.fuel_async_yield_interval(Some(16384)).unwrap();
    store.set_fuel(GRANT).unwrap();
    let mut slot = Some(store);
    let mut task = driver::Task {
        context: ctx,
        site: 73,
        callback: None,
    };
    // SAFETY: only setup uses the task handoff for initial byte admission.
    let instance = unsafe {
        continuation::drive(&mut slot, &mut task, async |s| {
            linker.instantiate_async(s, guest).await
        })
    }
    .unwrap();
    let mut store = slot.unwrap();
    let memory = instance.get_memory(&mut store, "memory").unwrap();
    store.data_mut().memory = Some(memory);
    let call = instance.get_typed_func(&mut store, "repeat").unwrap();
    (store, call)
}

#[test]
#[ignore = "isolated allocation counter and release measurement"]
fn import_floor() {
    let mut verified = 0;
    let cold = Instant::now();
    let guest = module(NUMERIC);
    if !cfg!(debug_assertions) {
        println!("prepare_ns {}", cold.elapsed().as_nanos());
    }
    root(|ctx| unsafe {
        let start = Instant::now();
        let mut f = Fixture::new(ctx, &guest, "repeat");
        if !cfg!(debug_assertions) {
            println!("instantiate_ns {}", start.elapsed().as_nanos());
        }
        let (mut store, call) = control(ctx, &guest);
        let mut page = vec![0u8; 65536];
        for allocate in [false, true] {
            for batch in 0..36 {
                for n in [0u64, 1, 16, 256, 4096] {
                    let host = if allocate { 3 } else { 1 };
                    let fuel = 10 * n + 5;
                    let due = fuel.div_ceil(16) + host * n;
                    let expected = n * (n + 1) / 2;
                    for k in 0..3 {
                        let arm = (batch + k) % 3;
                        let mut work = Work {
                            allocate,
                            ..Work::default()
                        };
                        if arm == 1 {
                            store.data_mut().work = Work {
                                allocate,
                                ..Work::default()
                            }
                        }
                        if arm == 2 {
                            assert!(steps::hirsel_core_step_enter(ctx, BUDGET))
                        }
                        let before = ALLOCS.load(Ordering::Relaxed);
                        let start = Instant::now();
                        let (result, balance) = match arm {
                            0 => {
                                let mut left = black_box(GRANT);
                                for word in (1..=n).rev() {
                                    left = left.checked_sub(10 + host * 16).unwrap();
                                    black_box(work.invoke(word as u32, page.as_mut_slice()));
                                }
                                (0, left.checked_sub(5).unwrap())
                            }
                            1 => {
                                store.set_fuel(GRANT).unwrap();
                                let out = super::host(73, || {
                                    ready(call.call_async(&mut store, n as i32))
                                });
                                work.checksum = store.data().work.checksum;
                                (out, store.get_fuel().unwrap())
                            }
                            _ => {
                                let out = f
                                    .call(ctx, n as i32, &mut |c, _, word, bytes| {
                                        if allocate && !steps::take_many(c, 2, 74) {
                                            return Err(End::Recorded);
                                        }
                                        Ok(work.invoke(word, bytes))
                                    })
                                    .unwrap();
                                (out, f.store.as_ref().unwrap().get_fuel().unwrap())
                            }
                        };
                        let ns = start.elapsed().as_nanos();
                        let allocations = ALLOCS.load(Ordering::Relaxed) - before;
                        assert_eq!((result, work.checksum, work.cursor), (0, expected, 0));
                        assert_eq!(balance, GRANT - 16 * n * host - fuel);
                        if arm == 2 {
                            assert_eq!(steps::remaining(&*ctx), Some(BUDGET - due));
                            steps::leave(&mut *ctx);
                        }
                        if batch >= 6 {
                            // Exactly one Wasmtime entry allocation, including at zero imports.
                            assert_eq!(allocations, u64::from(arm != 0));
                            verified += 1;
                            if cfg!(debug_assertions) {
                                continue;
                            }
                            println!(
                                "sample {} {} {n} {arm} {ns} {allocations} {expected} {due}",
                                u8::from(allocate),
                                batch - 6
                            )
                        }
                    }
                }
            }
        }
        if cfg!(debug_assertions) {
            return;
        }
        for batch in 0..36 {
            for k in 0..2 {
                let enabled = (batch + k) % 2 != 0;
                let start = Instant::now();
                for _ in 0..100_000 {
                    let c = black_box(ctx);
                    if enabled {
                        assert!(steps::contained_checkpoint(c, 73))
                    }
                }
                let ns = start.elapsed().as_nanos();
                if batch >= 6 {
                    println!("probe {} {} {ns}", batch - 6, u8::from(enabled))
                }
            }
        }
    });
    assert_eq!(verified, 900);
    println!("verified {verified} entries");
}
