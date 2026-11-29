use std::{ptr, ptr::NonNull};

/// A pinned task supplies the timer links that its dispatcher owns.
///
/// # Safety
/// Each task must own distinct, stable timer storage for the whole time it is linked.
pub unsafe trait Timed: Sized {
    /// # Safety
    /// The caller owns the live task's scheduling turn.
    unsafe fn timer(task: *mut Self) -> *mut Timer<Self>;
}

pub struct Timer<T> {
    parent: *mut T,
    children: [*mut T; 2],
    /// Host CLOCK_MONOTONIC nanoseconds.
    deadline: u64,
    /// Zero for a detached timer.
    pub arm: u64,
}

/// Complete binary min-heap over the tasks' prepaid links. The arm sequence
/// preserves FIFO expiry at equal deadlines, including after a re-arm.
pub struct TimerHeap<T> {
    root: *mut T,
    len: usize,
    arm_sequence: u64,
}

impl<T> Default for Timer<T> {
    fn default() -> Self {
        Self {
            parent: ptr::null_mut(),
            children: [ptr::null_mut(); 2],
            deadline: 0,
            arm: 0,
        }
    }
}

impl<T> Default for TimerHeap<T> {
    fn default() -> Self {
        Self {
            root: ptr::null_mut(),
            len: 0,
            arm_sequence: 0,
        }
    }
}

impl<T: Timed> TimerHeap<T> {
    pub fn root(&self) -> *mut T {
        self.root
    }
    pub fn deadline(&self) -> Option<u64> {
        // SAFETY: only pinned operations belong to this heap.
        NonNull::new(self.root).map(|task| unsafe { (*T::timer(task.as_ptr())).deadline })
    }

    unsafe fn precedes(a: *mut T, b: *mut T) -> bool {
        // SAFETY: both pointers name live tasks owned by the scheduler turn.
        unsafe {
            ((*T::timer(a)).deadline, (*T::timer(a)).arm)
                < ((*T::timer(b)).deadline, (*T::timer(b)).arm)
        }
    }

    /// Follow a one-based heap index's bits below the leading 1.
    unsafe fn at(&self, index: usize) -> *mut T {
        debug_assert!((1..=self.len).contains(&index));
        // SAFETY: the complete tree has a node at every index through len.
        unsafe {
            let mut bit = (1 << index.ilog2()) >> 1;
            let mut task = self.root;
            while bit != 0 {
                task = (*T::timer(task)).children[usize::from(index & bit != 0)];
                bit >>= 1;
            }
            task
        }
    }

    unsafe fn replace(&mut self, old: *mut T, new: *mut T) {
        // SAFETY: old is linked in the heap. A non-null new task is being
        // moved to its position by the exclusive scheduler turn.
        unsafe {
            let parent = (*T::timer(old)).parent;
            if parent.is_null() {
                self.root = new;
            } else {
                let side = usize::from((*T::timer(parent)).children[1] == old);
                (*T::timer(parent)).children[side] = new;
            }
            if !new.is_null() {
                (*T::timer(new)).parent = parent;
            }
        }
    }

    unsafe fn set_children(task: *mut T, children: [*mut T; 2]) {
        // SAFETY: all non-null pointers are live tasks in this turn's heap.
        unsafe {
            (*T::timer(task)).children = children;
            for child in children {
                if !child.is_null() {
                    (*T::timer(child)).parent = task;
                }
            }
        }
    }

    /// Exchange two adjacent positions without changing the tree's shape.
    unsafe fn exchange_with_parent(&mut self, task: *mut T, parent: *mut T) {
        // SAFETY: both tasks are live, and parent is task's current parent.
        unsafe {
            let mut children = (*T::timer(parent)).children;
            let side = usize::from(children[1] == task);
            children[side] = parent;
            self.replace(parent, task);
            Self::set_children(parent, (*T::timer(task)).children);
            Self::set_children(task, children);
        }
    }

    unsafe fn sift_up(&mut self, task: *mut T) {
        // SAFETY: task is a live heap node and only its order may be wrong.
        unsafe {
            let mut parent = (*T::timer(task)).parent;
            while !parent.is_null() && Self::precedes(task, parent) {
                self.exchange_with_parent(task, parent);
                parent = (*T::timer(task)).parent;
            }
        }
    }

    unsafe fn sift_down(&mut self, task: *mut T) {
        // SAFETY: task and its descendants are live nodes in this turn's heap.
        unsafe {
            loop {
                let [left, right] = (*T::timer(task)).children;
                if left.is_null() {
                    return;
                }
                let child = if !right.is_null() && Self::precedes(right, left) {
                    right
                } else {
                    left
                };
                if !Self::precedes(child, task) {
                    return;
                }
                self.exchange_with_parent(child, task);
            }
        }
    }

    /// # Safety
    /// The task is pinned and detached. Its turn owns this heap until removal.
    pub unsafe fn insert(&mut self, task: *mut T, deadline: u64) {
        // SAFETY: this turn owns the parked task, which is not armed.
        unsafe {
            debug_assert_eq!((*T::timer(task)).arm, 0);
            self.arm_sequence = self
                .arm_sequence
                .checked_add(1)
                .unwrap_or_else(|| crate::run_stop::stop_static(b"TimerArms"));
            let index = self.len + 1;
            let parent = if self.len == 0 {
                self.root = task;
                ptr::null_mut()
            } else {
                let parent = self.at(index / 2);
                (*T::timer(parent)).children[index % 2] = task;
                parent
            };
            self.len = index;
            (*T::timer(task)) = Timer {
                parent,
                children: [ptr::null_mut(); 2],
                deadline,
                arm: self.arm_sequence,
            };
            self.sift_up(task);
        }
    }

    /// # Safety
    /// The pinned task is detached or belongs to this heap. Its turn owns the links.
    pub unsafe fn remove(&mut self, task: *mut T) {
        // SAFETY: only this turn mutates the live task's timer. Its links
        // locate it directly when armed.
        unsafe {
            if (*T::timer(task)).arm == 0 {
                return;
            }
            let last = self.at(self.len);
            self.replace(last, ptr::null_mut());
            self.len -= 1;
            if last != task {
                self.replace(task, last);
                Self::set_children(last, (*T::timer(task)).children);
                let parent = (*T::timer(last)).parent;
                if !parent.is_null() && Self::precedes(last, parent) {
                    self.sift_up(last);
                } else {
                    self.sift_down(last);
                }
            }
            (*T::timer(task)) = Timer::default();
        }
    }
}

/// A detached batch in deadline order. The dispatcher pins the tasks while draining it.
pub struct DueTimers<T> {
    next: *mut T,
}
impl<T: Timed> DueTimers<T> {
    /// # Safety
    /// The remaining tasks and their detached timer links are exclusively owned and pinned.
    pub unsafe fn next(&mut self) -> Option<*mut T> {
        let task = NonNull::new(self.next)?.as_ptr();
        unsafe {
            self.next = (*T::timer(task)).parent;
            (*T::timer(task)).parent = ptr::null_mut();
        }
        Some(task)
    }
}
impl<T: Timed> TimerHeap<T> {
    /// Detach the entire expired prefix before waking its first task. A new arm
    /// at this same timestamp is considered only on the next turn.
    ///
    /// # Safety
    /// The dispatcher owns every linked task and pins each until its wake.
    pub unsafe fn take_due(&mut self, sample: super::clock::TimerSample) -> DueTimers<T> {
        let mut next = ptr::null_mut();
        let mut tail = &raw mut next;
        unsafe {
            while self
                .deadline()
                .is_some_and(|deadline| sample.includes(deadline))
            {
                let task = self.root();
                self.remove(task);
                *tail = task;
                tail = &raw mut (*T::timer(task)).parent;
            }
        }
        DueTimers { next }
    }
}
