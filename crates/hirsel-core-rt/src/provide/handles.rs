//! A port's live objects by id, with every part's Released notice ordered by
//! its stamp, so `next` finds the oldest notice without walking the objects:
//! a server holding many idle sockets pays a lookup, not a scan, per call.
use super::{Handle, State};
use std::collections::{BTreeMap, BTreeSet};

/// `by_id` is the one owner of each object's state; `released` holds
/// `(stamp, id, write half)` for exactly its parts in `State::Released`, and
/// every write goes through `insert`, `remove` or `update`, which keep it so.
#[derive(Default)]
pub(super) struct Handles {
    by_id: BTreeMap<u64, Handle>,
    released: BTreeSet<(u64, u64, bool)>,
}

/// `h`'s parts awaiting a Released notice: its read half (or whole), then its
/// write half.
fn notices(id: u64, h: &Handle) -> impl Iterator<Item = (u64, u64, bool)> {
    let read = match h.state {
        State::Released(at) => Some((at, id, false)),
        _ => None,
    };
    let write = match h.write {
        Some(State::Released(at)) => Some((at, id, true)),
        _ => None,
    };
    read.into_iter().chain(write)
}

impl Handles {
    pub(super) fn get(&self, id: &u64) -> Option<&Handle> {
        self.by_id.get(id)
    }

    pub(super) fn contains_key(&self, id: &u64) -> bool {
        self.by_id.contains_key(id)
    }

    pub(super) fn is_empty(&self) -> bool {
        self.by_id.is_empty()
    }

    pub(super) fn range(
        &self,
        range: impl std::ops::RangeBounds<u64>,
    ) -> impl Iterator<Item = (&u64, &Handle)> {
        self.by_id.range(range)
    }

    pub(super) fn insert(&mut self, id: u64, h: Handle) {
        self.remove(&id);
        self.released.extend(notices(id, &h));
        self.by_id.insert(id, h);
    }

    pub(super) fn remove(&mut self, id: &u64) -> Option<Handle> {
        let h = self.by_id.remove(id)?;
        for notice in notices(*id, &h) {
            self.released.remove(&notice);
        }
        Some(h)
    }

    /// Change object `id` in place; None when there is no such object.
    pub(super) fn update<R>(
        &mut self,
        id: &u64,
        change: impl FnOnce(&mut Handle) -> R,
    ) -> Option<R> {
        let h = self.by_id.get_mut(id)?;
        for notice in notices(*id, h) {
            self.released.remove(&notice);
        }
        let result = change(h);
        self.released.extend(notices(*id, h));
        Some(result)
    }

    /// The oldest part awaiting its notice: `(stamp, id, write half)`.
    pub(super) fn oldest_released(&self) -> Option<(u64, u64, bool)> {
        let oldest = self.released.first().copied();
        #[cfg(test)]
        assert_eq!(
            oldest,
            self.by_id.iter().flat_map(|(&id, h)| notices(id, h)).min(),
            "the Released index names exactly the released parts"
        );
        oldest
    }
}
