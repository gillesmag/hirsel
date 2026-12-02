use crate::tasks::Continuations;
use crate::unit::ledger::{LedgerTake, Took, conn::ConnCore};
use crate::units_lang::{self, LangUnit};

/// An effective ledger take at the receiving domain's current position.
pub(crate) struct UnitArrival(Took, usize);

impl UnitArrival {
    #[inline(always)]
    unsafe fn admit(unit: &mut LangUnit, took: Took, id: usize) -> Self {
        // SAFETY: callers hold the unit commit and have just taken the arrival.
        unsafe { units_lang::takes::take(unit, &took, id) };
        Self(took, id)
    }

    pub(crate) fn into_parts(self) -> (Took, usize) {
        (self.0, self.1)
    }

    /// Apply the takes through a last-release notice under the owner's commit.
    pub(crate) unsafe fn released(unit: &mut LangUnit, (took, id, _info): LedgerTake, wake: bool) {
        // SAFETY: the owner pins every handle reached by this release.
        unsafe {
            let arrival = Self::admit(unit, took, id);
            units_lang::on_take(unit, arrival, wake, None);
        }
    }

    /// A single item for the active receiver needs no waiter dispatch.
    #[inline(always)]
    pub(crate) unsafe fn single_item(unit: &mut LangUnit, conn: &ConnCore) -> Option<Self> {
        if !unit.ctx.take_single_item(conn) {
            return None;
        }
        // SAFETY: the caller owns the receiver and its commit.
        Some(unsafe { Self::admit(unit, Took::Item, std::ptr::from_ref(conn).addr()) })
    }
}

#[inline(always)]
pub(crate) fn unit_pending(unit: &LangUnit) -> bool {
    let pending = unit.ctx.port.pending();
    #[cfg(any(feature = "unit-check", feature = "testing"))]
    let pending = pending || unit.ctx.has_reached();
    #[cfg(feature = "record")]
    let pending = pending || unit.ctx.parking;
    pending
}

/// Drain effective arrivals before arming the owner's port again.
/// # Safety
/// The caller owns the unit for the duration of its commit.
pub(crate) unsafe fn pump_unit(
    u: &mut LangUnit,
    receiving: bool,
    directory: Option<&Continuations>,
) {
    let wake_inboxes = u.ctx.waits_over(u8::from(receiving));
    loop {
        #[cfg(feature = "record")]
        let took_replay = unsafe { units_lang::replay::take_one(u, directory) };
        while let Some((took, id, _info)) = u.ctx.take() {
            unsafe {
                let arrival = UnitArrival::admit(u, took, id);
                units_lang::on_take(u, arrival, wake_inboxes, directory);
            }
        }
        #[cfg(feature = "record")]
        if took_replay {
            continue;
        }
        #[cfg(any(feature = "unit-check", feature = "testing", feature = "record"))]
        u.ctx.hold_published();
        if u.ctx.port.arm() {
            return;
        }
    }
}
