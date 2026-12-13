//! A single store-local rendezvous. Only the polling stack can run Wasm.
//! Only the embedding stack can spend steps, switch tasks or use a lease.
use crate::ledger::{GRANULE, Ledger};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Waker};
use wasmtime::{Caller, Error, Memory, Store, Trap};

#[derive(Debug)]
pub enum Stop {
    Recorded,
    Boundary(&'static [u8]),
    Engine(Error),
}

impl From<Error> for Stop {
    fn from(error: Error) -> Self {
        Self::Engine(error)
    }
}

pub trait Host {
    type Charges: Default;
    /// Pin the frame and register its destruction for dispatcher takeover.
    /// # Safety
    /// The caller must not let frame references span abandonment or escape.
    unsafe fn scoped<F, R>(&mut self, frame: F, run: impl FnOnce(&mut Self, *mut F) -> R) -> R;
    /// A refusal may switch tasks. Only borrow the charge list afterwards.
    fn admit(&mut self, bytes: u64) -> impl FnOnce(&mut Self::Charges) -> bool;
    fn on_stack<R>(&self, f: impl FnOnce() -> R) -> R;
    fn remaining(&self) -> Option<u64>;
    fn debit(&mut self, n: u64) -> Result<(), Stop>;
    fn checkpoint(&mut self) -> Result<(), Stop>;
    /// Pay the dispatch step and enter the checked callback.
    fn dispatch(&mut self, slot: usize, word: u32, bytes: GuestMemory<'_>) -> Result<u32, Stop>;
}

struct Lease(*mut [u8]);
// SAFETY: the unique producer is parked with KeepStore. The consumer moves
// with that same task and can only take the lease once. No user state moves
// through the cell. The driver revokes it before polling or dropping the fiber.
unsafe impl Send for Lease {}

enum Turn {
    Idle,
    Admit(u64),
    Fuel(u64),
    Import(u64, usize, u32, Lease),
    Reply(u64, u32),
    Stop,
}

type Cell = Arc<Mutex<Turn>>;

fn replace(cell: &Cell, next: Turn) -> Turn {
    std::mem::replace(
        &mut *cell
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner),
        next,
    )
}

fn exchange(cell: &Cell, request: impl FnOnce() -> Turn) -> Poll<Result<(u64, u32), Error>> {
    let mut turn = cell
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    match std::mem::replace(&mut *turn, Turn::Idle) {
        Turn::Idle => {
            *turn = request();
            Poll::Pending
        }
        Turn::Reply(fuel, word) => Poll::Ready(Ok((fuel, word))),
        _ => Poll::Ready(Err(Error::msg("entry stopped"))),
    }
}

pub struct Exchange {
    cell: Cell,
    memory: Option<Memory>,
}

impl Default for Exchange {
    fn default() -> Self {
        Self {
            cell: Arc::new(Mutex::new(Turn::Idle)),
            memory: None,
        }
    }
}

pub trait Owner: Send + 'static {
    type Charges: Default;
    fn charges(&mut self) -> &mut Self::Charges;
    fn exchange(&self) -> &Exchange;
}

impl Exchange {
    pub async fn admit(&self, bytes: u64) -> Result<bool, Error> {
        if bytes == 0 {
            return Ok(true);
        }
        let (_, allowed) =
            std::future::poll_fn(|_| exchange(&self.cell, || Turn::Admit(bytes))).await?;
        Ok(allowed != 0)
    }

    pub fn bind(&mut self, memory: Memory) {
        self.memory = Some(memory);
    }
}

pub fn configure<T: Owner>(store: &mut Store<T>) -> Result<(), Error> {
    store.fuel_async_yield_interval(Some(GRANULE))?;
    let cell = store.data().exchange().cell.clone();
    store.fuel_checkpoint(move |left| {
        exchange(&cell, || Turn::Fuel(left)).map(|r| r.map(|(fuel, _)| fuel))
    });
    Ok(())
}

/// # Safety
/// Called directly by an async entry's typed wrapper. Only migratable
/// values may be live on the fiber. The caller must propagate errors.
pub unsafe fn import<T: Owner>(
    mut caller: Caller<'_, T>,
    slot: usize,
    word: u32,
) -> Result<u32, Error> {
    let left = caller.get_fuel()?;
    let channel = caller.data().exchange();
    let memory = channel
        .memory
        .ok_or_else(|| Error::msg("missing entry memory"))?;
    let cell = channel.cell.clone();
    // SAFETY: the wrapper holds only a Caller, a memory handle and scalar
    // words. The future retains this borrow from the first poll through reply.
    let (fuel, reply) = unsafe {
        caller.poll_memory(memory, |bytes| {
            exchange(&cell, || Turn::Import(left, slot, word, Lease(bytes)))
        })??
    };
    caller.set_fuel(fuel)?;
    Ok(reply)
}

const INVALID: Stop = Stop::Boundary(b"invalid engine continuation");

enum Phase {
    Ready,
    Polling,
    Parked,
    Borrowed(Lease),
}

/// No memory reference crosses a callback checkpoint. Each access borrows
/// just the selected range for the duration of a checked copy.
pub struct GuestMemory<'a> {
    phase: *mut Phase,
    scope: std::marker::PhantomData<&'a mut ()>,
}

impl GuestMemory<'_> {
    fn bytes(&mut self) -> &mut [u8] {
        // SAFETY: the unique token cannot escape dispatch. The dispatcher
        // changes phase only after permanently retiring the owner's stack.
        unsafe {
            let Phase::Borrowed(lease) = &mut *self.phase else {
                std::process::abort()
            };
            &mut *lease.0
        }
    }

    pub fn size(&mut self) -> usize {
        self.bytes().len()
    }

    pub fn read<const N: usize>(&mut self, at: usize) -> Option<[u8; N]> {
        self.bytes().get(at..)?.get(..N)?.try_into().ok()
    }

    pub fn write(&mut self, at: usize, source: &[u8]) -> Option<()> {
        self.bytes()
            .get_mut(at..)?
            .get_mut(..source.len())?
            .copy_from_slice(source);
        Some(())
    }
}

/// The async block owns the Store by value. Rust drops its awaited operation
/// (including FiberFuture::dispose) before the Store it borrows. On Ready
/// the Store moves to output before leaving the native stack. Charges are
/// last in field order so both exits refund only after engine disposal.
struct Frame<F, T: Owner, R> {
    phase: Phase,
    cell: Cell,
    future: F,
    output: Option<(Store<T>, Option<Result<R, Error>>)>,
    charges: T::Charges,
}

impl<F, T: Owner, R> Drop for Frame<F, T, R> {
    fn drop(&mut self) {
        // A native poll returns to its caller even on a peer stop. Never
        // attempt to dispose a running fiber through a second pointer.
        assert!(!matches!(self.phase, Phase::Polling));
        self.phase = Phase::Ready;
        replace(&self.cell, Turn::Idle);
    }
}

struct Entry<'a, H> {
    host: &'a mut H,
    ledger: Ledger,
}

impl<H: Host> Entry<'_, H> {
    fn exhaust(&mut self) -> Stop {
        while let Some(left) = self.host.remaining() {
            // A slice may both lend out our last step and return residuals.
            if let Err(stop) = self.host.debit(left.max(1)) {
                return stop;
            }
        }
        Stop::Engine(Trap::OutOfFuel.into())
    }

    fn settle(&mut self, left: u64, handoff: bool) -> Result<(), Stop> {
        if self.ledger.exhausted(left, handoff) {
            return Err(self.exhaust());
        }
        let due = self.ledger.settle(left, false).ok_or(INVALID)?;
        self.host.debit(due)?;
        self.host.checkpoint()
    }

    // SAFETY: scoped pins the frame and grants exclusive task access until
    // abandonment. Only raw addresses into it may span calls to the host.
    unsafe fn handoff<F, T: Owner<Charges = H::Charges>, R>(
        &mut self,
        frame: *mut Frame<F, T, R>,
    ) -> Result<(), Stop> {
        let request = unsafe { replace(&(*frame).cell, Turn::Idle) };
        let word = match request {
            Turn::Admit(bytes) => {
                let record = self.host.admit(bytes);
                // SAFETY: the engine has no access to the detached charges.
                unsafe {
                    let allowed = record(&mut (*frame).charges);
                    replace(&(*frame).cell, Turn::Reply(0, u32::from(allowed)));
                }
                return Ok(());
            }
            Turn::Fuel(left) => {
                self.settle(left, true)?;
                0
            }
            Turn::Import(left, slot, word, lease) => {
                self.settle(left, true)?;
                // SAFETY: only this turn may use the parked fiber's lease.
                let phase = unsafe { &raw mut (*frame).phase };
                unsafe { *phase = Phase::Borrowed(lease) };
                let result = self.host.dispatch(
                    slot,
                    word,
                    GuestMemory {
                        phase,
                        scope: std::marker::PhantomData,
                    },
                );
                unsafe { *phase = Phase::Parked };
                let value = result?;
                self.host.checkpoint()?;
                value
            }
            _ => return Err(INVALID),
        };
        let remaining = self.host.remaining();
        if remaining.is_some() != self.ledger.bounded {
            return Err(INVALID);
        }
        let grant = self.ledger.resume(remaining);
        unsafe { replace(&(*frame).cell, Turn::Reply(grant, word)) };
        Ok(())
    }

    fn finish<R>(&mut self, left: u64, outcome: Result<R, Error>) -> Result<R, Stop> {
        match outcome {
            Ok(value) => {
                self.settle(left, false)?;
                Ok(value)
            }
            Err(error) => {
                if crate::load::is_host_memory(&error) {
                    return Err(error.into());
                }
                if self.ledger.exhausted(left, false)
                    || error.downcast_ref::<Trap>() == Some(&Trap::OutOfFuel)
                {
                    return Err(self.exhaust());
                }
                if error.is::<Trap>() {
                    let due = self.ledger.settle(left, true).ok_or(INVALID)?;
                    self.host
                        .debit(due.min(self.host.remaining().unwrap_or(due)))?;
                }
                Err(error.into())
            }
        }
    }
}

/// # Safety
/// Supply a single Wasmtime async operation on a configured exclusive Store.
/// The host must pin the frame, never abandon a native poll, and either
/// return normally or destroy the frame once after dispatch permanently ends.
/// No operation may retain an operand beyond the invocation.
pub unsafe fn drive<T: Owner, R>(
    slot: &mut Option<Store<T>>,
    host: &mut impl Host<Charges = T::Charges>,
    operation: impl AsyncFnOnce(&mut Store<T>) -> Result<R, Error>,
) -> Result<R, Stop> {
    let ledger = Ledger::new(host.remaining());
    let mut store = slot.take().ok_or(INVALID)?;
    store.set_fuel(ledger.armed)?;
    let frame = Frame {
        phase: Phase::Ready,
        cell: store.data().exchange().cell.clone(),
        charges: std::mem::take(store.data_mut().charges()),
        future: async move {
            let result = operation(&mut store).await;
            (store, result)
        },
        output: None::<(Store<T>, Option<Result<R, Error>>)>,
    };
    // SAFETY: no frame borrow crosses a task operation. A peer can publish
    // an end inside poll, but the host leaves only after phase is updated.
    unsafe {
        host.scoped(frame, |host, frame| {
            let mut entry = Entry { host, ledger };
            let mut stop = None;
            loop {
                let ready = entry.host.on_stack(|| {
                    let frame = &mut *frame;
                    frame.phase = Phase::Polling;
                    let future = std::pin::Pin::new_unchecked(&mut frame.future);
                    match future.poll(&mut Context::from_waker(Waker::noop())) {
                        Poll::Pending => {
                            frame.phase = Phase::Parked;
                            false
                        }
                        Poll::Ready(output) => {
                            frame.output = Some((output.0, Some(output.1)));
                            frame.phase = Phase::Ready;
                            true
                        }
                    }
                });
                if ready {
                    break;
                }
                if let Some(reason) = stop {
                    return Err(reason);
                }
                if let Err(reason) = entry.handoff(frame) {
                    replace(&(*frame).cell, Turn::Stop);
                    stop = Some(reason);
                }
            }
            // Keep the Store under dispatcher custody across final debits.
            let (store, value) = (*frame).output.as_mut().ok_or(INVALID)?;
            let left = store.get_fuel()?;
            let outcome = value.take().ok_or(INVALID)?;
            let result = match stop {
                Some(reason) => Err(reason),
                None => entry.finish(left, outcome),
            };
            let (mut store, _) = (*frame).output.take().ok_or(INVALID)?;
            *store.data_mut().charges() = std::mem::take(&mut (*frame).charges);
            *slot = Some(store);
            result
        })
    }
}
