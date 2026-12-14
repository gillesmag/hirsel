//! Unit time of the profiling runtime: each Unit's cumulative time per
//! scheduling state, kept in cycle-counter ticks on the Unit and stored as
//! `UnitTime` records when the Unit ends and at most once a window before.
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering::Relaxed};

use hirsel_observation_format::{UnitCause, UnitState};

use crate::prof::{Kind, append, now_ns};

/// Where a Unit's time is charged. Blocked phases follow [`UnitCause`].
#[derive(Clone, Copy)]
pub(crate) enum Phase {
    Running,
    Runnable,
    Wake,
    Timer,
    Vacate,
}

const PHASES: [(UnitState, UnitCause); 5] = [
    (UnitState::Running, UnitCause::None),
    (UnitState::Runnable, UnitCause::None),
    (UnitState::Blocked, UnitCause::Wake),
    (UnitState::Blocked, UnitCause::Timer),
    (UnitState::Blocked, UnitCause::Vacate),
];
const NO_PHASE: u8 = u8::MAX;
const WINDOW_NS: f64 = 1_000_000.0;

/// Set while a capture with task records runs.
static UNITS: AtomicBool = AtomicBool::new(false);
static ORIGIN: [AtomicU64; 2] = [AtomicU64::new(0), AtomicU64::new(0)];
static WINDOW_TICKS: AtomicU64 = AtomicU64::new(0);

pub(crate) fn start_units(tasks: bool) {
    ORIGIN[0].store(ticks(), Relaxed);
    ORIGIN[1].store(now_ns(), Relaxed);
    WINDOW_TICKS.store(0, Relaxed);
    UNITS.store(tasks, Relaxed);
}

pub(crate) fn stop_units() {
    UNITS.store(false, Relaxed);
}

/// The cycle counter: cheaper than the monotonic clock and steady across
/// cores. Emitted totals convert it against the clock.
#[inline(always)]
fn ticks() -> u64 {
    #[cfg(target_arch = "x86_64")]
    {
        let (low, high): (u32, u32);
        // SAFETY: rdtsc reads the time-stamp counter and touches no memory.
        unsafe {
            std::arch::asm!("rdtsc", out("eax") low, out("edx") high, options(nomem, nostack, preserves_flags));
        }
        (u64::from(high) << 32) | u64::from(low)
    }
    #[cfg(target_arch = "aarch64")]
    {
        let value: u64;
        // SAFETY: the virtual counter is readable at EL0 and touches no memory.
        unsafe {
            std::arch::asm!("mrs {value}, cntvct_el0", value = out(reg) value, options(nomem, nostack, preserves_flags));
        }
        value
    }
    #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
    now_ns()
}

/// A Unit's time per phase, in counter ticks, since the capture began. The
/// scheduler serializes every transition of one Unit, so plain loads and
/// stores suffice.
pub(crate) struct UnitClock {
    since: AtomicU64,
    phase: AtomicU8,
    ticks: [AtomicU64; 5],
    entries: [AtomicU64; 5],
    emitted: AtomicU64,
}

impl Default for UnitClock {
    fn default() -> Self {
        Self {
            since: AtomicU64::new(0),
            phase: AtomicU8::new(NO_PHASE),
            ticks: Default::default(),
            entries: Default::default(),
            emitted: AtomicU64::new(0),
        }
    }
}

impl UnitClock {
    /// Charge the phase that ends now and start `next`.
    #[inline(always)]
    fn charge(&self, next: u8) -> Option<u64> {
        if !UNITS.load(Relaxed) {
            return None;
        }
        let now = ticks();
        if let Some(slot) = self.ticks.get(usize::from(self.phase.load(Relaxed))) {
            let spent = now.saturating_sub(self.since.load(Relaxed));
            slot.store(slot.load(Relaxed) + spent, Relaxed);
        }
        if let Some(entries) = self.entries.get(usize::from(next)) {
            entries.store(entries.load(Relaxed) + 1, Relaxed);
        }
        self.phase.store(next, Relaxed);
        self.since.store(now, Relaxed);
        Some(now)
    }

    #[inline(always)]
    pub(crate) fn enter(&self, phase: Phase) {
        self.charge(phase as u8);
    }

    /// The turn ended in `next`, or the Unit ended with `None`. Totals reach
    /// the profile at the end and at most once a window otherwise.
    #[inline(always)]
    pub(crate) fn leave(&self, unit: u64, next: Option<Phase>) {
        let Some(now) = self.charge(next.map_or(NO_PHASE, |phase| phase as u8)) else {
            return;
        };
        if next.is_none()
            || now.wrapping_sub(self.emitted.load(Relaxed)) >= WINDOW_TICKS.load(Relaxed)
        {
            self.emit(unit, now, next.is_none());
        }
    }

    #[cold]
    fn emit(&self, unit: u64, now: u64, ended: bool) {
        self.emitted.store(now, Relaxed);
        let elapsed = now.saturating_sub(ORIGIN[0].load(Relaxed));
        let ns_per_tick = if elapsed == 0 {
            1.0
        } else {
            now_ns().saturating_sub(ORIGIN[1].load(Relaxed)) as f64 / elapsed as f64
        };
        if ns_per_tick > 0.0 {
            WINDOW_TICKS.store((WINDOW_NS / ns_per_tick) as u64, Relaxed);
        }
        for (index, (state, cause)) in PHASES.into_iter().enumerate() {
            let entries = self.entries[index].load(Relaxed);
            if entries != 0 {
                let ns = (self.ticks[index].load(Relaxed) as f64 * ns_per_tick) as u64;
                append(
                    Kind::UnitTime,
                    &[unit, state as u64, cause as u64, ns, entries],
                    &[],
                );
            }
        }
        if ended {
            append(
                Kind::UnitTime,
                &[unit, UnitState::Ended as u64, UnitCause::None as u64, 0, 1],
                &[],
            );
        }
    }
}
