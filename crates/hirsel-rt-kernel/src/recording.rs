//! Recording coordinates carried by queued refunds across units.
pub mod fault;
pub mod group;
pub mod units;

use crate::limit::LimitRecord;
use hirsel_tape_format::{SurvivorKind, SurvivorName};
use std::{
    collections::HashMap,
    ptr::NonNull,
    sync::atomic::{AtomicPtr, AtomicU64, Ordering},
};

/// mc-units-untied counters: block writes, block bytes, payload bytes
/// recorded, payload bytes skipped by the order-only variant, then the
/// `C_*` counters below.
pub static TAPE_COUNTS: [AtomicU64; 9] = [const { AtomicU64::new(0) }; 9];
/// Nanoseconds recording tasks spent handing off (or writing) closed blocks.
pub const C_WORKER_NS: usize = 4;
/// Recordings truncated because the writer's queue was full.
pub const C_TRUNCATED: usize = 5;
/// Nanoseconds the writer thread spent writing.
pub const C_WRITER_NS: usize = 6;
/// The writer's write calls (one per batch of one file's blocks).
pub const C_WRITER_CALLS: usize = 7;
/// Files whose output stopped at a failed write.
pub const C_WRITE_FAILED: usize = 8;

static FLUSH: AtomicPtr<()> = AtomicPtr::new(std::ptr::null_mut());

/// The tape writer registers its drain when its thread starts.
pub fn install_flush(flush: fn()) {
    FLUSH.store(flush as *mut (), Ordering::Release);
}

/// Wait until every queued recording block is in its file. Nothing is
/// queued before a writer registers.
pub fn flush() {
    let flush = FLUSH.load(Ordering::Acquire);
    if !flush.is_null() {
        // SAFETY: only `install_flush` publishes non-null values, cast from fn().
        unsafe { std::mem::transmute::<*mut (), fn()>(flush)() }
    }
}

/// A tape cell can be reused once a recording ends. The cell address and
/// its generation together identify the recording that can accept a refund.
#[derive(Clone, Copy, Eq, PartialEq)]
pub struct RecordingId {
    address: usize,
    generation: u32,
}

impl RecordingId {
    pub fn new<T: ?Sized>(cell: &'static T, generation: u32) -> Self {
        Self {
            address: std::ptr::from_ref(cell).cast::<()>().addr(),
            generation,
        }
    }
}

/// A pool's pending RETIRED input. Hand-over changes its recorder while the
/// pool retains the name assigned by its home stream.
#[derive(Clone, Copy)]
pub struct Retirement {
    pub owner: RecordingId,
    pub kind: SurvivorKind,
    pub stream: u32,
    pub pool: u64,
}

impl Retirement {
    pub fn survivor(self) -> SurvivorName {
        SurvivorName {
            kind: self.kind,
            stream: self.stream,
            ordinal: self.pool >> 1,
        }
    }
}

/// Unmatched foreign posts and replayed TAKEs. A zero-byte post represents one
/// structural pin, so it cannot be aggregated with the charged byte balance.
#[derive(Default)]
pub struct Refunds {
    posted: Credits,
    taken: Credits,
}

#[derive(Default)]
struct Credits {
    bytes: HashMap<NonNull<LimitRecord>, u64>,
    zeros: HashMap<NonNull<LimitRecord>, usize>,
}

impl Credits {
    fn reconcile(&mut self, other: &mut Self, payer: NonNull<LimitRecord>, amount: u64) {
        if amount == 0 {
            if let Some(count) = other.zeros.get_mut(&payer) {
                *count -= 1;
                if *count == 0 {
                    other.zeros.remove(&payer);
                }
            } else {
                *self.zeros.entry(payer).or_default() += 1;
            }
            return;
        }
        let mut remaining = amount;
        if let Some(balance) = other.bytes.get_mut(&payer) {
            let covered = remaining.min(*balance);
            *balance -= covered;
            remaining -= covered;
            if *balance == 0 {
                other.bytes.remove(&payer);
            }
        }
        if remaining != 0 {
            *self.bytes.entry(payer).or_default() += remaining;
        }
    }
}

impl Refunds {
    /// A physical post waits for its recorded TAKE unless a prior TAKE covers it.
    pub fn post(&mut self, payer: NonNull<LimitRecord>, amount: u64) {
        self.posted.reconcile(&mut self.taken, payer, amount);
    }

    /// The owner credits this TAKE at its event even when the post arrives later.
    pub fn take(&mut self, payer: NonNull<LimitRecord>, amount: u64) {
        self.taken.reconcile(&mut self.posted, payer, amount);
    }

    /// Retirement folds remaining physical posts, then releases their zero pins.
    pub fn finish(self, mut refund: impl FnMut(NonNull<LimitRecord>, u64)) {
        for (slot, bytes) in self.posted.bytes {
            refund(slot, bytes);
        }
        for (slot, count) in self.posted.zeros {
            for _ in 0..count {
                refund(slot, 0);
            }
        }
    }
}
