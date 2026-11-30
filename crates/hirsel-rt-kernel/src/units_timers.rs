use super::*;

/// The latest deadline sorts first, so the worker removes the earliest from
/// the end. Unit ID orders simultaneous deadlines as in the poller's queue.
type Deadlines = Vec<(u64, u32)>;

#[cfg(feature = "unit-check")]
pub(super) fn snapshot<T>(entries: &Deadlines, relative: impl Fn(u64) -> T) -> Vec<(T, u32)> {
    entries
        .iter()
        .rev()
        .map(|&(at, id)| (relative(at), id))
        .collect()
}

impl Slot {
    fn publish_minimum(&self, entries: &Deadlines) {
        self.next_timer.store(
            entries.last().map_or(u64::MAX, |entry| entry.0),
            Ordering::SeqCst,
        );
    }
}

pub fn add_timer(p: &Pool, ix: usize, at: u64, u: &Unit) {
    if at == u64::MAX {
        return;
    }
    let slot = &p.slots[ix];
    {
        let mut entries = slot.timers.lock().unwrap();
        let entry = (at, u.id());
        let index = entries.partition_point(|e| *e > entry);
        entries.insert(index, entry);
        u.extensions()
            .timer_slot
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
    let mut entries = slot.timers.lock().unwrap();
    if ext.timer_slot.load(Ordering::Relaxed) == NONE {
        return;
    }
    let index = entries
        .iter()
        .position(|entry| entry.1 == u.id())
        .expect("live Unit timer");
    entries.remove(index);
    ext.timer_slot.store(NONE, Ordering::Release);
    slot.publish_minimum(&entries);
}

/// A live timer pins this occupant until the claim clears the registration.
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
    let mut entries = slot.timers.lock().unwrap();
    while let Some(&(at, id)) = entries.last() {
        if at > now {
            break;
        }
        entries.pop();
        let unit = unit_ref(id).expect("registered timer unit");
        bump(S_TIMER_FIRES);
        wake(&unit);
        // A concurrent claim must clear this arm under the slot lock before
        // it can run guest code, retire, or register the next wait.
        unit.extensions().timer_slot.store(NONE, Ordering::Release);
    }
    slot.publish_minimum(&entries);
}
