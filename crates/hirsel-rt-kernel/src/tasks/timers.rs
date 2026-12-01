//! Each dispatcher owns a binary min-heap of task keys. Each timer stores its
//! heap position so a wake or cancellation can unlink it without a search.
use super::clock::TimerSample;
use std::{cmp::Ordering, num::NonZeroUsize};

#[derive(Default)]
pub struct Timer {
    position: Option<NonZeroUsize>,
    pub arm: u64,
}

#[derive(Clone, Copy)]
struct Entry<K> {
    deadline: u64,
    arm: u64,
    task: K,
}

impl<K> Entry<K> {
    fn order(&self, other: &Self) -> Ordering {
        (self.deadline, self.arm).cmp(&(other.deadline, other.arm))
    }
}

pub struct TimerHeap<K> {
    sequence: u64,
    active: Option<Box<TimerStorage<K>>>,
}

struct TimerStorage<K> {
    entries: Vec<Entry<K>>,
    due: Vec<(K, u64)>,
}

impl<K> Default for TimerHeap<K> {
    fn default() -> Self {
        Self {
            sequence: 0,
            active: None,
        }
    }
}

/// The serial scheduler owns these positions, one per live task.
pub trait Positions<K> {
    fn timer(&mut self, task: K) -> &mut Timer;
    fn remove_timer(&mut self, task: K) -> Option<Timer>;
}

impl<K: Copy> TimerHeap<K> {
    /// Even after the last arm retires, its identity must not be reused.
    pub fn has_issued_arm(&self) -> bool {
        self.sequence != 0
    }

    pub fn deadline(&self) -> Option<u64> {
        self.active
            .as_ref()?
            .entries
            .first()
            .map(|entry| entry.deadline)
    }

    pub fn insert(&mut self, positions: &mut impl Positions<K>, key: K, deadline: u64) {
        debug_assert!(positions.timer(key).position.is_none());
        self.sequence = self
            .sequence
            .checked_add(1)
            .unwrap_or_else(|| crate::run_stop::stop_static(b"TimerArms"));
        let entry = Entry {
            deadline,
            arm: self.sequence,
            task: key,
        };
        positions.timer(key).arm = self.sequence;
        let storage = self.active.get_or_insert_with(|| {
            Box::new(TimerStorage {
                entries: Vec::new(),
                due: Vec::new(),
            })
        });
        let index = storage.entries.len();
        // Reserve the expiry snapshot at arm time. Delivery only copies keys.
        if storage.due.capacity() <= index {
            storage.due.reserve(index + 1 - storage.due.len());
        }
        storage.entries.push(entry);
        storage.sift(positions, index, entry);
    }

    #[inline(never)]
    pub fn remove(&mut self, positions: &mut impl Positions<K>, key: K) {
        if let Some(position) = positions.remove_timer(key).and_then(|timer| timer.position) {
            let storage = self.active.as_mut().unwrap();
            let index = position.get() - 1;
            storage.remove(positions, index);
        }
    }

    /// Snapshot the expired prefix before delivering the first wake. Later
    /// arms share neither the snapshot nor the captured arm identities.
    pub fn capture_due(&mut self, positions: &mut impl Positions<K>, sample: TimerSample) -> usize {
        let Some(storage) = &mut self.active else {
            return 0;
        };
        storage.due.clear();
        while let Some(entry) = storage
            .entries
            .first()
            .copied()
            .filter(|e| sample.includes(e.deadline))
        {
            let timer = positions.timer(entry.task);
            timer.position = None;
            timer.arm = entry.arm;
            storage.remove(positions, 0);
            storage.due.push((entry.task, entry.arm));
        }
        storage.due.len()
    }

    pub fn captured(&self, index: usize) -> (K, u64) {
        self.active.as_ref().unwrap().due[index]
    }
    /// The dispatch turn has delivered every captured expiry. An empty heap
    /// can release its scratch without reusing any previous arm number.
    pub fn release_inactive(&mut self) {
        if self.deadline().is_none() {
            self.active = None;
        }
    }
}

impl<K: Copy> TimerStorage<K> {
    fn remove(&mut self, positions: &mut impl Positions<K>, index: usize) {
        let last = self.entries.pop().unwrap();
        if index < self.entries.len() {
            self.sift(positions, index, last);
        }
    }

    fn sift(&mut self, positions: &mut impl Positions<K>, mut index: usize, entry: Entry<K>) {
        let upwards = index > 0 && entry.order(&self.entries[(index - 1) / 2]).is_lt();
        loop {
            let other = if upwards {
                if index == 0 {
                    break;
                }
                let parent = (index - 1) / 2;
                if !entry.order(&self.entries[parent]).is_lt() {
                    break;
                }
                parent
            } else {
                let left = index * 2 + 1;
                if left >= self.entries.len() {
                    break;
                }
                let right = left + 1;
                let child = if right < self.entries.len()
                    && self.entries[right].order(&self.entries[left]).is_lt()
                {
                    right
                } else {
                    left
                };
                if !self.entries[child].order(&entry).is_lt() {
                    break;
                }
                child
            };
            self.entries[index] = self.entries[other];
            positions.timer(self.entries[index].task).position = NonZeroUsize::new(index + 1);
            index = other;
        }
        self.entries[index] = entry;
        positions.timer(entry.task).position = NonZeroUsize::new(index + 1);
    }
}
