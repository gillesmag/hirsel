//! Work queues for untied units. The worker owns its private slot. Other workers
//! steal from the back of its local queue when they run dry, and take from its
//! front on their fairness turn.
use super::Mutex;
use super::atomics::{AtomicPtr, AtomicU32, AtomicUsize};
use std::{cell::Cell, collections::VecDeque, ptr, sync::atomic::Ordering};

/// A pinned unit directory entry. The directory owns lifetime and reuse.
pub struct UnitPointer<T>(pub *const T);
impl<T> Clone for UnitPointer<T> {
    fn clone(&self) -> Self {
        *self
    }
}
impl<T> Copy for UnitPointer<T> {}
// SAFETY: the handle never dereferences the pointer. The scheduler that takes
// it resumes the unit under the directory's exclusive dispatch protocol.
unsafe impl<T: Sync> Send for UnitPointer<T> {}

#[derive(Clone, Copy)]
pub enum Queue {
    Private,
    Local,
    Injector,
    Stolen,
}

pub struct WorkQueues<T> {
    locals: Vec<Mutex<VecDeque<UnitPointer<T>>>>,
    lifo: Vec<AtomicPtr<T>>,
    lifo_runs: Vec<AtomicU32>,
    injector: Mutex<VecDeque<UnitPointer<T>>>,
    queued: AtomicUsize,
}

const LIFO_RUNS: u32 = 3;
const FAIR_EVERY: u32 = 61;
thread_local! {
    // Turns this worker has taken since it last looked past its own work first.
    static TURNS: Cell<u32> = const { Cell::new(0) };
}

impl<T> WorkQueues<T> {
    pub fn new(workers: usize) -> Self {
        Self {
            locals: (0..workers).map(|_| Mutex::new(VecDeque::new())).collect(),
            lifo: (0..workers)
                .map(|_| AtomicPtr::new(ptr::null_mut()))
                .collect(),
            lifo_runs: (0..workers).map(|_| AtomicU32::new(0)).collect(),
            injector: Mutex::new(VecDeque::new()),
            queued: AtomicUsize::new(0),
        }
    }

    pub fn queued(&self, order: Ordering) -> usize {
        self.queued.load(order)
    }
    pub fn private(&self, ix: usize) -> Option<&AtomicPtr<T>> {
        self.lifo.get(ix)
    }

    pub fn enqueue(&self, ix: usize, from_unit: bool, unit: UnitPointer<T>, notify: impl FnOnce()) {
        if ix < self.locals.len() && from_unit {
            let prev = self.lifo[ix].load(Ordering::Relaxed);
            self.lifo[ix].store(unit.0.cast_mut(), Ordering::Relaxed);
            if !prev.is_null() {
                self.push(Some(ix), UnitPointer(prev));
                notify();
            }
            return;
        }
        self.push((ix < self.locals.len()).then_some(ix), unit);
        notify();
    }
    /// The owning worker cannot finish its turn. Let a searcher claim the
    /// task it would otherwise run from its private slot.
    pub fn share_private(&self, ix: usize) {
        let private = self.lifo[ix].swap(ptr::null_mut(), Ordering::Relaxed);
        if !private.is_null() {
            self.push(Some(ix), UnitPointer(private));
        }
    }
    pub fn push(&self, local: Option<usize>, unit: UnitPointer<T>) {
        let queue = local.map_or(&self.injector, |ix| &self.locals[ix]);
        queue
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push_back(unit);
        self.queued.fetch_add(1, Ordering::SeqCst);
    }
    /// The longest-queued unit that is not worker `ix`'s own: the injector's
    /// front, else the front of the next other worker's queue that holds one.
    fn waiting_elsewhere(&self, ix: usize) -> Option<(UnitPointer<T>, Queue)> {
        if let Some(u) = self
            .injector
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .pop_front()
        {
            return Some((u, Queue::Injector));
        }
        (1..self.locals.len()).find_map(|j| {
            let v = (ix + j) % self.locals.len();
            let u = self.locals[v]
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .pop_front()?;
            Some((u, Queue::Stolen))
        })
    }
    /// The next unit for worker `ix`, taken off the queues and the count.
    pub fn find(
        &self,
        ix: usize,
        fire_timers: impl FnOnce(),
        notify: impl FnOnce(),
        count: impl Fn(Queue),
        #[cfg(feature = "testing")] found: impl Fn(Queue),
    ) -> Option<UnitPointer<T>> {
        // A worker kept busy by its private slot or its own queue still takes
        // from the injector, and then from the front of another worker's
        // queue, every FAIR_EVERY turns (Go's schedtick % 61). Yielded and
        // outside-woken units are not held back behind it for ever, and
        // neither are the units queued on a worker whose running unit
        // computes without bound (PACK-13).
        let turns = TURNS.get() + 1;
        TURNS.set(turns);
        if turns >= FAIR_EVERY {
            TURNS.set(0);
            if self.queued.load(Ordering::SeqCst) != 0
                && let Some((u, from)) = self.waiting_elsewhere(ix)
            {
                self.queued.fetch_sub(1, Ordering::SeqCst);
                // This unit may itself compute without bound, and no other
                // worker reaches this worker's private slot.
                if !self.lifo[ix].load(Ordering::Relaxed).is_null() {
                    self.share_private(ix);
                    notify();
                }
                if matches!(from, Queue::Stolen) {
                    count(Queue::Stolen);
                }
                #[cfg(feature = "testing")]
                found(from);
                return Some(u);
            }
        }
        let l = self.lifo[ix].load(Ordering::Relaxed);
        if !l.is_null() {
            self.lifo[ix].store(ptr::null_mut(), Ordering::Relaxed);
            let runs = self.lifo_runs[ix].load(Ordering::Relaxed);
            if runs < LIFO_RUNS {
                self.lifo_runs[ix].store(runs + 1, Ordering::Relaxed);
                count(Queue::Private);
                #[cfg(feature = "testing")]
                found(Queue::Private);
                return Some(UnitPointer(l));
            }
            // Out of private runs. Take the slot only when this worker's
            // queue is empty, as it would come first there.
            if self.locals[ix]
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .is_empty()
            {
                self.lifo_runs[ix].store(0, Ordering::Relaxed);
                #[cfg(feature = "testing")]
                found(Queue::Private);
                return Some(UnitPointer(l));
            }
            self.push(Some(ix), UnitPointer(l));
            notify();
        }
        self.lifo_runs[ix].store(0, Ordering::Relaxed);
        if self.queued.load(Ordering::SeqCst) == 0 {
            fire_timers();
            if self.queued.load(Ordering::SeqCst) == 0 {
                return None;
            }
        }
        let taken = |u: UnitPointer<T>| {
            self.queued.fetch_sub(1, Ordering::SeqCst);
            Some(u)
        };
        if let Some(u) = self.locals[ix]
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .pop_front()
        {
            #[cfg(feature = "testing")]
            found(Queue::Local);
            return taken(u);
        }
        if let Some(u) = self
            .injector
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .pop_front()
        {
            #[cfg(feature = "testing")]
            found(Queue::Injector);
            return taken(u);
        }
        for j in 1..self.locals.len() {
            let v = (ix + j) % self.locals.len();
            if let Ok(mut q) = self.locals[v].try_lock() {
                if let Some(u) = q.pop_back() {
                    drop(q);
                    count(Queue::Stolen);
                    #[cfg(feature = "testing")]
                    found(Queue::Stolen);
                    return taken(u);
                }
            }
        }
        None
    }
}

#[cfg(feature = "unit-check")]
impl<T> WorkQueues<T> {
    pub fn checked_count(&self) -> &AtomicUsize {
        &self.queued
    }
    pub fn local(&self, ix: usize) -> &Mutex<VecDeque<UnitPointer<T>>> {
        &self.locals[ix]
    }
    pub fn lifo(&self, ix: usize) -> &AtomicPtr<T> {
        &self.lifo[ix]
    }
    pub fn lifo_runs(&self, ix: usize) -> &AtomicU32 {
        &self.lifo_runs[ix]
    }
    pub fn injector(&self) -> &Mutex<VecDeque<UnitPointer<T>>> {
        &self.injector
    }
}
