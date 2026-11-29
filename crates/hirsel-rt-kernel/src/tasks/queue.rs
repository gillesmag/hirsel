//! A dispatcher's ready FIFO and the deferred FIFO of tasks that exhausted a poll turn.
use hirsel_core_ids::launch::TEST_SCHEDULE_ENV;
use hirsel_core_net::SplitMix64;
use std::ptr;

// Tasks that become ready mid-round append to the queue for the next round.
pub struct TestChooser {
    draw: SplitMix64,
    remaining: usize,
}

impl TestChooser {
    pub fn from_launch() -> Option<Self> {
        let seed = std::env::var(TEST_SCHEDULE_ENV).ok()?.parse().ok()?;
        Some(Self {
            // "hirselT1" is the v1 test scheduler's SplitMix stream.
            draw: SplitMix64::new(seed, u64::from_be_bytes(*b"hirselT1")),
            remaining: 0,
        })
    }

    fn next(&mut self) -> usize {
        let index = if self.remaining == 1 {
            0
        } else {
            self.draw.choose(self.remaining)
        };
        self.remaining -= 1;
        index
    }
}

/// # Safety
/// A pinned node has one writable next link exclusively owned by its serial dispatcher.
pub unsafe trait Runnable: Sized {
    /// # Safety
    /// The dispatcher owns this live node for the duration of the access.
    unsafe fn ready_link(task: *mut Self) -> *mut *mut Self;
}

pub struct ReadyQueues<T> {
    head: *mut T,
    tail: *mut T,
    deferred: *mut T,
    deferred_tail: *mut T,
}

impl<T: Runnable> ReadyQueues<T> {
    pub fn new() -> Self {
        Self {
            head: ptr::null_mut(),
            tail: ptr::null_mut(),
            deferred: ptr::null_mut(),
            deferred_tail: ptr::null_mut(),
        }
    }

    pub fn first(&self) -> *mut T {
        self.head
    }
    pub fn is_empty(&self) -> bool {
        self.head.is_null() && self.deferred.is_null()
    }

    /// # Safety
    /// The task is unqueued, exclusively owned and stays pinned until removed.
    #[inline]
    pub unsafe fn push(&mut self, task: *mut T, deferred: bool) {
        let (head, tail) = if deferred {
            (&mut self.deferred, &mut self.deferred_tail)
        } else {
            (&mut self.head, &mut self.tail)
        };
        unsafe {
            *T::ready_link(task) = ptr::null_mut();
            if tail.is_null() {
                *head = task;
            } else {
                *T::ready_link(*tail) = task;
            }
            *tail = task;
        }
    }

    pub fn advance(&mut self) {
        if self.head.is_null() {
            self.head = std::mem::replace(&mut self.deferred, ptr::null_mut());
            self.tail = std::mem::replace(&mut self.deferred_tail, ptr::null_mut());
        }
    }

    #[cfg(feature = "testing")]
    pub fn depth(&self) -> u64 {
        let mut depth = 0;
        for mut next in [self.head, self.deferred] {
            while !next.is_null() {
                depth += 1;
                next = unsafe { *T::ready_link(next) };
            }
        }
        depth
    }

    /// # Safety
    /// Caller advanced the queues and the head is non-null.
    pub unsafe fn choose(&mut self, chooser: &mut TestChooser) -> *mut T {
        unsafe {
            if chooser.remaining == 0 {
                if !self.deferred.is_null() {
                    *T::ready_link(self.tail) =
                        std::mem::replace(&mut self.deferred, ptr::null_mut());
                    self.tail = std::mem::replace(&mut self.deferred_tail, ptr::null_mut());
                }
                let mut ready = self.head;
                while !ready.is_null() {
                    chooser.remaining += 1;
                    ready = *T::ready_link(ready);
                }
            }
            let mut selected = self.head;
            for _ in 0..chooser.next() {
                selected = *T::ready_link(selected);
            }
            self.remove(selected)
        }
    }

    /// # Safety
    /// The task is a member of one of these queues.
    pub unsafe fn remove(&mut self, task: *mut T) -> *mut T {
        // SAFETY: Ready is queued in one of these two lists; idle owns both.
        unsafe {
            for (head, tail) in [
                (&mut self.head, &mut self.tail),
                (&mut self.deferred, &mut self.deferred_tail),
            ] {
                let mut link = head as *mut *mut T;
                let mut before = ptr::null_mut();
                while !(*link).is_null() {
                    if *link == task {
                        *link = *T::ready_link(task);
                        if *tail == task {
                            *tail = before;
                        }
                        *T::ready_link(task) = ptr::null_mut();
                        return task;
                    }
                    before = *link;
                    link = T::ready_link(*link);
                }
            }
        }
        unreachable!("ready task has lost its queue");
    }
}
