//! Recording coordinates carried by queued refunds across units.
pub mod fault;
pub mod group;

use crate::limit::LimitRecord;
use hirsel_tape_format::{SurvivorKind, SurvivorName};
use std::{collections::HashMap, ptr::NonNull};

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
