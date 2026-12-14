//! Scheduler transitions of a Unit for the testing observer and the profiling
//! runtime. Without either feature every hook is empty.
use super::{After, Unit};
#[cfg(feature = "prof")]
use crate::prof_units::Phase;
#[cfg(feature = "testing")]
use std::sync::atomic::{AtomicU32, AtomicU64};

/// What the observers keep on each Unit.
pub(crate) struct Marks {
    #[cfg(feature = "testing")]
    pub(super) queue_ns: AtomicU64,
    #[cfg(feature = "testing")]
    pub(super) queue_cpu: AtomicU32,
    #[cfg(feature = "prof")]
    clock: crate::prof_units::UnitClock,
}

impl Default for Marks {
    fn default() -> Self {
        Self {
            #[cfg(feature = "testing")]
            queue_ns: AtomicU64::new(0),
            #[cfg(feature = "testing")]
            queue_cpu: AtomicU32::new(u32::MAX),
            #[cfg(feature = "prof")]
            clock: Default::default(),
        }
    }
}

#[inline(always)]
pub(super) fn queued(u: &Unit) {
    #[cfg(feature = "testing")]
    super::observe::queued(u);
    #[cfg(feature = "prof")]
    u.note.clock.enter(Phase::Runnable);
    let _ = u;
}

#[inline(always)]
pub(super) fn running(u: &Unit) {
    #[cfg(feature = "prof")]
    u.note.clock.enter(Phase::Running);
    let _ = u;
}

#[inline(always)]
pub(super) fn left(u: &Unit, after: &After) {
    #[cfg(feature = "prof")]
    {
        let next = match after {
            After::Wait(Some(_)) | After::Vacate(Some(_)) => Some(Phase::Timer),
            After::Vacate(None) => Some(Phase::Vacate),
            After::Wait(None) => Some(Phase::Wake),
            After::Done(_) => None,
            After::Run | After::Yield => return,
        };
        u.note.clock.leave(u.key().0, next);
    }
    let _ = (u, after);
}
