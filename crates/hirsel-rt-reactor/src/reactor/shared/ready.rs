use std::collections::HashMap;
use std::sync::{Arc, Mutex};

#[derive(Clone, Default)]
pub struct SharedReadyQueue(Arc<Mutex<Pending>>);

#[derive(Default)]
struct Pending {
    indices: HashMap<u64, Option<usize>>,
    ready: Vec<u64>,
}

impl SharedReadyQueue {
    pub fn register(&self, ordinal: u64) -> SharedReady {
        let previous = self
            .0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .indices
            .insert(ordinal, None);
        debug_assert!(previous.is_none());
        SharedReady {
            queue: self.clone(),
            ordinal,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .ready
            .is_empty()
    }

    /// Exchange an emptied buffer for this turn's work. Later marks are for
    /// the next turn, even when they concern an ordinal in this batch.
    pub fn drain(&self, out: &mut Vec<u64>) {
        debug_assert!(out.is_empty());
        let mut pending = self.0.lock().unwrap_or_else(|e| e.into_inner());
        std::mem::swap(out, &mut pending.ready);
        for ordinal in out.iter() {
            *pending.indices.get_mut(ordinal).unwrap() = None;
        }
    }
}

#[derive(Clone)]
pub struct SharedReady {
    queue: SharedReadyQueue,
    ordinal: u64,
}

impl SharedReady {
    /// Schedule one check, regardless of how many sources mark it this turn.
    pub fn mark(&self) {
        let mut pending = self.queue.0.lock().unwrap_or_else(|e| e.into_inner());
        let index = pending.ready.len();
        if let Some(slot @ None) = pending.indices.get_mut(&self.ordinal) {
            *slot = Some(index);
            pending.ready.push(self.ordinal);
        }
    }

    /// Retire the ordinal and ignore marks from completions already in flight.
    pub(super) fn close(&self) {
        let mut pending = self.queue.0.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(Some(index)) = pending.indices.remove(&self.ordinal) {
            pending.ready.swap_remove(index);
            if let Some(moved) = pending.ready.get(index).copied() {
                *pending.indices.get_mut(&moved).unwrap() = Some(index);
            }
        }
    }
}
