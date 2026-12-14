//! Scheduler transitions of a Unit for the testing observer and the profiling
//! runtime. Without either feature every hook is empty.
use super::{After, Unit};

#[inline(always)]
pub(super) fn queued(u: &Unit) {
    #[cfg(feature = "testing")]
    super::observe::queued(u);
    #[cfg(feature = "prof")]
    state(u, UnitState::Runnable, UnitCause::None);
}

#[inline(always)]
pub(super) fn running(u: &Unit) {
    #[cfg(feature = "prof")]
    state(u, UnitState::Running, UnitCause::None);
    let _ = u;
}

#[inline(always)]
pub(super) fn left(u: &Unit, after: &After) {
    #[cfg(feature = "prof")]
    match after {
        After::Wait(deadline) | After::Vacate(deadline) => {
            let cause = match (after, deadline) {
                (_, Some(_)) => UnitCause::Timer,
                (After::Vacate(_), None) => UnitCause::Vacate,
                _ => UnitCause::Wake,
            };
            state(u, UnitState::Blocked, cause);
        }
        After::Done(_) => state(u, UnitState::Ended, UnitCause::None),
        After::Run | After::Yield => {}
    }
    let _ = (u, after);
}

#[cfg(feature = "prof")]
use crate::prof_join::{UnitCause, UnitState};

#[cfg(feature = "prof")]
fn state(u: &Unit, state: UnitState, cause: UnitCause) {
    crate::prof_join::unit_state(u.key().0, state, cause, 0);
}
