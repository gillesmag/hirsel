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
    entries: Vec<Entry<K>>,
    sequence: u64,
    due: Vec<(K, u64)>,
}

impl<K> Default for TimerHeap<K> {
    fn default() -> Self {
        Self {
            entries: Vec::new(),
            sequence: 0,
            due: Vec::new(),
        }
    }
}

/// The serial scheduler owns these positions, one per live task.
pub trait Positions<K> {
    fn timer(&mut self, task: K) -> &mut Timer;
}

impl<K: Copy> TimerHeap<K> {
    pub fn deadline(&self) -> Option<u64> {
        self.entries.first().map(|entry| entry.deadline)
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
        let index = self.entries.len();
        // Reserve the expiry snapshot at arm time. Delivery only copies keys.
        if self.due.capacity() <= index {
            self.due.reserve(index + 1 - self.due.len());
        }
        self.entries.push(entry);
        self.sift(positions, index, entry);
    }

    pub fn remove(&mut self, positions: &mut impl Positions<K>, key: K) {
        let timer = positions.timer(key);
        timer.arm = 0;
        if let Some(position) = timer.position.take() {
            let index = position.get() - 1;
            let last = self.entries.pop().unwrap();
            if index < self.entries.len() {
                self.sift(positions, index, last);
            }
        }
    }

    /// Snapshot the expired prefix before delivering the first wake. Later
    /// arms share neither the snapshot nor the captured arm identities.
    pub fn capture_due(&mut self, positions: &mut impl Positions<K>, sample: TimerSample) -> usize {
        self.due.clear();
        while let Some(entry) = self
            .entries
            .first()
            .copied()
            .filter(|e| sample.includes(e.deadline))
        {
            self.remove(positions, entry.task);
            positions.timer(entry.task).arm = entry.arm;
            self.due.push((entry.task, entry.arm));
        }
        self.due.len()
    }

    pub fn captured(&self, index: usize) -> (K, u64) {
        self.due[index]
    }
}
