//! The serial dispatcher's task identities. A wait belongs to its directory even
//! when a different worker runs the next turn. Child slots can be reused after
//! retirement; keys kept by an earlier arm never resolve to the new task.
use super::{Task, WaitTimer};
use hirsel_rt_kernel::limit::SlotPages;
use std::cell::UnsafeCell;
use std::{num::NonZeroU32, ptr};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct TaskKey {
    slot: u32,
    generation: NonZeroU32,
}

impl TaskKey {
    pub(super) const ROOT: Self = Self {
        slot: 0,
        generation: NonZeroU32::MIN,
    };
}

/// The register and its wait queues have fixed addresses across worker turns.
#[derive(Default)]
pub(super) struct Continuation {
    pub(super) waiters: Waiters,
    pub(super) waiting_on: *mut Waiters,
    ready_next: Option<TaskKey>,
    previous: Option<TaskKey>,
    next: Option<TaskKey>,
    pub(super) timer: WaitTimer,
}

#[derive(Default)]
struct Slot {
    task: *mut Task,
    generation: Option<NonZeroU32>,
    next_free: Option<NonZeroU32>,
    record: Continuation,
}

#[derive(Default)]
struct Children {
    slots: SlotPages<UnsafeCell<Slot>>,
    free: Option<NonZeroU32>,
}

#[derive(Default)]
pub(super) struct Continuations {
    root: UnsafeCell<Slot>,
    children: Option<Box<Children>>,
}

impl Continuations {
    pub(super) fn mount_root(&mut self, task: *mut Task) {
        self.root.get_mut().task = task;
        self.root.get_mut().generation = Some(TaskKey::ROOT.generation);
    }

    pub(super) fn insert(&mut self, task: *mut Task) -> TaskKey {
        let children = self.children.get_or_insert_with(Box::default);
        let (index, slot) = match children.free {
            Some(index) => {
                let slot = children.slots.get(index.get() as usize).unwrap().get();
                // SAFETY: only the dispatcher has access to a vacant slot.
                children.free = unsafe { (*slot).next_free.take() };
                (index, slot)
            }
            None => {
                let index = children
                    .slots
                    .len()
                    .checked_add(1)
                    .and_then(|n| u32::try_from(n).ok())
                    .and_then(NonZeroU32::new)
                    .unwrap_or_else(|| hirsel_rt_kernel::run_stop::stop_static(b"TaskIds"));
                let slot = children.slots.fresh(|_| UnsafeCell::default());
                (index, UnsafeCell::raw_get(slot.as_ptr()))
            }
        };
        // SAFETY: the dispatcher owns this slot exclusively through publication.
        let entry = unsafe { &mut *slot };
        let generation = entry
            .generation
            .map_or(NonZeroU32::MIN, |old| old.checked_add(1).unwrap());
        entry.generation = Some(generation);
        entry.task = task;
        TaskKey {
            slot: index.get(),
            generation,
        }
    }

    fn slot(&self, key: TaskKey) -> Option<ptr::NonNull<Slot>> {
        let cell = if key.slot == 0 {
            &self.root
        } else {
            self.children.as_ref()?.slots.get(key.slot as usize)?
        };
        // SAFETY: the directory's single dispatcher checks identity before use.
        let slot = ptr::NonNull::new(cell.get())?;
        // Read only the identity fields. A caller may already be using this
        // slot's queue while resolving a link into another continuation.
        unsafe {
            ((*slot.as_ptr()).generation == Some(key.generation)
                && !(*slot.as_ptr()).task.is_null())
            .then_some(slot)
        }
    }

    pub(super) fn resolve(&self, key: TaskKey) -> Option<ptr::NonNull<Task>> {
        // SAFETY: a live slot holds the dispatcher's task until retirement.
        unsafe { ptr::NonNull::new((*self.slot(key)?.as_ptr()).task) }
    }

    pub(super) fn record(&self, key: TaskKey) -> *mut Continuation {
        let slot = self.slot(key).expect("live task").as_ptr();
        // SAFETY: the slot is pinned and registration ends before reuse.
        unsafe { &raw mut (*slot).record }
    }

    pub(super) fn take_timer(&mut self, key: TaskKey, arm: u64) -> Option<ptr::NonNull<Task>> {
        let mut slot = self.slot(key)?;
        // SAFETY: the serial dispatcher has the slot's only scheduling turn.
        let slot = unsafe { slot.as_mut() };
        let WaitTimer::Host(timer) = &mut slot.record.timer else {
            return None;
        };
        if timer.arm != arm {
            return None;
        }
        timer.arm = 0;
        ptr::NonNull::new(slot.task)
    }

    pub(super) fn retire(&mut self, key: TaskKey) {
        let index = NonZeroU32::new(key.slot).expect("child task");
        let slot = self.slot(key).expect("live child").as_ptr();
        let children = self.children.as_mut().unwrap();
        // SAFETY: the dispatcher has drained the child's wait and consumed its handle.
        unsafe {
            (*slot).task = ptr::null_mut();
            (*slot).record = Continuation::default();
            if key.generation.get() < u32::MAX {
                (*slot).next_free = children.free.replace(index);
            }
        }
    }
}

impl hirsel_rt_kernel::tasks::queue::ReadyLinks<TaskKey> for Continuations {
    fn next(&self, key: TaskKey) -> Option<TaskKey> {
        // SAFETY: every queued key is live until the dispatcher removes it.
        unsafe { (*self.record(key)).ready_next }
    }
    fn set_next(&mut self, key: TaskKey, next: Option<TaskKey>) {
        // SAFETY: only the dispatcher changes scheduling links.
        unsafe { (*self.record(key)).ready_next = next }
    }
}

impl Task {
    // SAFETY: the caller owns the live task's scheduling turn.
    pub(super) unsafe fn continuation(task: *mut Self) -> *mut Continuation {
        unsafe { (*(*task).run).tasks.record((*task).key) }
    }
}

/// A circular FIFO. The last waiter's successor is the oldest waiter.
/// The condition and its dispatcher stay live until the last waiter unlinks.
#[derive(Default)]
pub(crate) struct Waiters {
    directory: *const Continuations,
    last: Option<TaskKey>,
}

impl Waiters {
    #[cfg(test)]
    pub(crate) fn is_empty(&self) -> bool {
        self.last.is_none()
    }

    unsafe fn at(&self, key: TaskKey) -> *mut Continuation {
        // SAFETY: the occupied wait queue pins its owning directory.
        unsafe { (*self.directory).record(key) }
    }

    pub(super) unsafe fn push(queue: *mut Self, task: *mut Task) {
        // SAFETY: the active task owns the queue. An occupied queue belongs to this run.
        unsafe {
            let key = (*task).key;
            (*queue).directory = &raw const (*(*task).run).tasks;
            let record = Task::continuation(task);
            (*record).waiting_on = queue;
            let last = (*queue).last.replace(key).unwrap_or(key);
            let tail = (*queue).at(last);
            let first = (*tail).next.unwrap_or(key);
            (*record).previous = Some(last);
            (*record).next = Some(first);
            (*tail).next = Some(key);
            (*(*queue).at(first)).previous = Some(key);
        }
    }

    pub(super) unsafe fn remove(task: *mut Task) {
        // SAFETY: the wait pins its queue. Removal happens before the key can retire.
        unsafe {
            (*(*task).run).disarm(task);
            let record = Task::continuation(task);
            let queue = &mut *(*record).waiting_on;
            let key = (*task).key;
            let next = (*record).next.take().unwrap();
            let previous = (*record).previous.take().unwrap();
            if next == key {
                queue.last = None;
                queue.directory = ptr::null();
            } else {
                (*queue.at(previous)).next = Some(next);
                (*queue.at(next)).previous = Some(previous);
                if queue.last == Some(key) {
                    queue.last = Some(previous);
                }
            }
            (*record).waiting_on = ptr::null_mut();
        }
    }

    /// # Safety
    /// The current commit holds the queue and its dispatcher throughout the wake.
    pub(crate) unsafe fn wake_all(
        queue: *mut Self,
        #[cfg(feature = "prof")] source: (super::WakeSource, *mut Task, u64),
    ) -> usize {
        let mut count = 0;
        // SAFETY: unlinking the head advances the FIFO before its task becomes runnable.
        unsafe {
            while let Some(last) = (*queue).last {
                let first = (*(*queue).at(last)).next.unwrap();
                let task = (*(*queue).directory).resolve(first).unwrap().as_ptr();
                #[cfg(feature = "prof")]
                super::prof_wake(task, source.0, source.1, source.2);
                Self::remove(task);
                (*(*task).run).ready(task);
                count += 1;
            }
        }
        count
    }
}
