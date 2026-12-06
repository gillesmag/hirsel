use super::*;
use crate::tasks::timers::{Positions, Timer, TimerHeap};
use std::ptr::NonNull;

/// An armed park: the Unit's extension holds its heap position, and its ID
/// orders simultaneous deadlines as in the poller's queue.
#[derive(Clone, Copy)]
pub struct Armed {
    ext: NonNull<UnitExtensions>,
    id: u32,
}

/// One slot's park deadlines, at most one per Unit.
#[derive(Default)]
pub struct Deadlines(TimerHeap<Armed>);

// SAFETY: a live timer pins its Unit and so its installed extension, and
// the slot lock that owns this heap guards each armed extension's position.
unsafe impl Send for Deadlines {}

/// The armed extensions' positions, under the slot lock.
struct SlotPositions;

impl Positions<Armed> for SlotPositions {
    fn timer(&mut self, armed: Armed) -> &mut Timer {
        // SAFETY: the slot lock owns this armed Unit's position.
        unsafe { &mut *armed.ext.as_ref().timer.get() }
    }

    fn remove_timer(&mut self, armed: Armed) -> Option<Timer> {
        Some(std::mem::take(self.timer(armed)))
    }
}

fn armed(u: &Unit, ext: &UnitExtensions) -> Armed {
    Armed {
        ext: NonNull::from(ext),
        id: u.id(),
    }
}

#[cfg(feature = "unit-check")]
pub(super) fn snapshot<T>(entries: &Deadlines, relative: impl Fn(u64) -> T) -> Vec<(T, u32)> {
    let mut armed: Vec<_> = entries.0.entries().map(|(at, a)| (at, a.id)).collect();
    armed.sort_unstable();
    armed
        .into_iter()
        .map(|(at, id)| (relative(at), id))
        .collect()
}

impl Slot {
    fn publish_minimum(&self, entries: &Deadlines) {
        self.next_timer
            .store(entries.0.deadline().unwrap_or(u64::MAX), Ordering::SeqCst);
    }
}

#[expect(clippy::expect_used, reason = "worker indices fit a u32")]
pub fn add_timer(p: &Pool, ix: usize, at: u64, u: &Unit) {
    if at == u64::MAX {
        return;
    }
    let slot = &p.slots[ix];
    {
        let mut entries = slot
            .timers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let ext = u.extensions();
        entries
            .0
            .insert_keyed(&mut SlotPositions, armed(u, ext), at, u64::from(u.id()));
        ext.timer_slot
            .store(ix.try_into().expect("worker index"), Ordering::Release);
        slot.publish_minimum(&entries);
    }
    if WORKER_IX.get() != ix {
        wake_slot(p, ix);
    }
}

/// Clear the previous park before guest entry. Expiry can win before the
/// claiming worker locks the slot. Only this worker can install another timer.
pub fn clear_timer(p: &Pool, u: &Unit) {
    let Some(ext) = u.installed_extensions() else {
        return;
    };
    let ix = ext.timer_slot.load(Ordering::Acquire);
    if ix == NONE {
        return;
    }
    let slot = &p.slots[ix as usize];
    let mut entries = slot
        .timers
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if ext.timer_slot.load(Ordering::Relaxed) == NONE {
        return;
    }
    entries.0.remove(&mut SlotPositions, armed(u, ext));
    ext.timer_slot.store(NONE, Ordering::Release);
    slot.publish_minimum(&entries);
}

/// A live timer pins this occupant until the claim clears the registration.
#[expect(clippy::expect_used, reason = "a timer names a live Unit")]
pub fn fire_timers(p: &Pool, ix: usize) {
    let slot = &p.slots[ix];
    let next = slot.next_timer.load(Ordering::SeqCst);
    if next == u64::MAX {
        return;
    }
    let now = now();
    if next > now {
        return;
    }
    let mut entries = slot
        .timers
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    while let Some(Armed { id, .. }) = entries.0.pop_due(&mut SlotPositions, now) {
        let unit = unit_ref(id).expect("registered timer unit");
        bump(S_TIMER_FIRES);
        wake(&unit);
        // A concurrent claim must clear this arm under the slot lock before
        // it can run guest code, retire, or register the next wait.
        unit.extensions().timer_slot.store(NONE, Ordering::Release);
    }
    slot.publish_minimum(&entries);
}
