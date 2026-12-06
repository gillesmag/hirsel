//! Recording coordinates carried by queued refunds across units.
pub mod fault;
pub mod group;
pub mod pace;
pub mod units;

use crate::limit::LimitRecord;
use hirsel_tape_format::{SurvivorKind, SurvivorName};
use std::{collections::HashMap, ptr::NonNull, sync::atomic::AtomicU64};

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

/// The chooser a recording's header names: commit order under an installed
/// ScheduleScript, else FIFO.
pub fn chooser() -> hirsel_tape_format::Chooser {
    #[cfg(any(feature = "unit-check", feature = "testing"))]
    {
        let task = crate::tasks::current_task();
        // A root's tape opens before its scheduler, whose run takes the script
        // installed on this thread. A task reads its own run's.
        let scripted = if task.is_null() {
            crate::schedule_script::installed().is_some()
        } else {
            // SAFETY: the running task pins its scheduler while the tape opens.
            unsafe { (*(*task).run).script.is_some() }
        };
        if scripted {
            return hirsel_tape_format::Chooser::Commit;
        }
    }
    hirsel_tape_format::Chooser::Fifo
}

unsafe extern "Rust" {
    /// Prepare a captured root before handing it to the unit scheduler: its
    /// tape group, None for an entry no tape captures, or the exit status of
    /// a run that ends before guest entry.
    /// # Safety
    /// Config and the context's grant registry remain pinned through the run.
    #[link_name = "hirsel_rt_recording_prepare_root"]
    pub unsafe fn prepare_root(
        context: *mut crate::Context,
        config: *const crate::process::Config,
        entry: crate::process::Entry,
    ) -> Result<Option<group::Group>, u8>;

    /// Check END after the root task has finished its final scheduler event.
    /// # Safety
    /// Config keeps its original state through completion.
    #[link_name = "hirsel_rt_recording_finish_root"]
    pub unsafe fn finish_root(
        config: *const crate::process::Config,
        entry: crate::process::Entry,
        failed: u8,
        charge: u64,
    ) -> u8;

    /// Decide a served port's handle reservation through the running task's
    /// tape: `reserve` when it records or has no tape, the taped decision
    /// with `private` carriers when it replays.
    #[link_name = "hirsel_rt_recording_observe_handles"]
    pub safe fn observe_handles(
        op: u8,
        count: u64,
        reserve: &dyn Fn() -> Option<u64>,
        private: &dyn Fn() -> u64,
    ) -> Option<u64>;

    /// Decide a served port's deadline through the running task's tape: the
    /// taped answer for an outside clock on replay, else `sample`'s.
    #[link_name = "hirsel_rt_recording_observe_deadline"]
    pub safe fn observe_deadline(
        op: u8,
        until: Option<(crate::provider::Provider, u64, u64)>,
        phase: hirsel_tape_format::Phase,
        sample: &mut dyn FnMut() -> crate::provider::deadline::Due,
    ) -> crate::provider::deadline::Due;

    /// Whether `provider` is a tape's: a capability the recording substituted.
    #[link_name = "hirsel_rt_recording_owns"]
    pub safe fn owns(provider: &crate::provider::Provider) -> bool;

    /// The source of a substituted capability, present only during recording.
    #[link_name = "hirsel_rt_recording_source"]
    pub safe fn source(
        provider: &crate::provider::Provider,
        handle: u64,
    ) -> Option<(crate::provider::Provider, u64)>;

    /// One stream's verdict line, `replay: VERDICT at N in UNIT`, without its
    /// newline (docs/recording.md, "Replay of a run with helpers"). A damaged
    /// block is the file's, so it names no unit.
    #[link_name = "hirsel_rt_recording_format_verdict"]
    pub safe fn format_verdict(fault: fault::Fault, at_corrupt: u64, unit: &str) -> String;

    /// The tape writer's drain: returns once every queued recording block
    /// is in its file. The recording provider linked into the run defines it.
    #[link_name = "hirsel_rt_recording_flush"]
    pub safe fn flush();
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
