//! A provider token or an outstanding host job opens the queue.
use super::SchedulerWake;
use std::sync::{Arc, Mutex, MutexGuard, atomic::Ordering};

/// One lock per Place of ports, selected by port address. A port's queue
/// pointer and the queue behind it are touched only under its Place lock, so
/// a publisher holding a late pin never reads a queue its owner released.
static PLACES: [Mutex<()>; 64] = [const { Mutex::new(()) }; 64];

pub(super) struct Queue<'a> {
    slot: &'a std::sync::atomic::AtomicPtr<ProviderQueue>,
    place: std::mem::ManuallyDrop<MutexGuard<'static, ()>>,
}

impl Drop for Queue<'_> {
    #[inline(never)]
    fn drop(&mut self) {
        // SAFETY: the guard is dropped here and nowhere else.
        unsafe { std::mem::ManuallyDrop::drop(&mut self.place) }
    }
}

/// The slot's low bits, which name the allocation kind and never change.
pub(super) const KIND: usize = align_of::<ProviderQueue>() - 1;

impl Queue<'_> {
    #[inline(never)]
    fn get(&mut self) -> Option<&mut ProviderQueue> {
        let queue = self.slot.load(Ordering::Relaxed);
        // SAFETY: the Place lock excludes every other reader and the release.
        unsafe { queue.map_addr(|queue| queue & !KIND).as_mut() }
    }

    #[inline(never)]
    fn open(&mut self) -> &mut ProviderQueue {
        if self.get().is_none() {
            self.put(Box::into_raw(Box::default()));
        }
        // SAFETY: as in get; the slot holds a queue.
        unsafe { self.get().unwrap_unchecked() }
    }

    fn put(&mut self, queue: *mut ProviderQueue) -> *mut ProviderQueue {
        let kind = self.slot.load(Ordering::Relaxed).addr() & KIND;
        let previous = self
            .slot
            .swap(queue.map_addr(|queue| queue | kind), Ordering::Relaxed);
        previous.map_addr(|queue| queue & !KIND)
    }

    pub(super) fn install(&mut self, queue: Box<ProviderQueue>) {
        self.release();
        self.put(Box::into_raw(queue));
    }

    #[inline(never)]
    fn release(&mut self) {
        let queue = self.put(std::ptr::null_mut());
        if !queue.is_null() {
            // SAFETY: an opener installed this box; the lock makes this the
            // only release.
            drop(unsafe { Box::from_raw(queue) });
        }
    }
}

#[derive(Default)]
pub(super) struct ProviderQueue {
    values: Vec<u64>,
    thread: Option<ThreadWake>,
}

struct ThreadWake {
    worker: std::thread::Thread,
    poller: Option<Arc<hirsel_core_net::Poller>>,
}

impl ProviderQueue {
    pub(super) fn for_thread() -> Box<Self> {
        Box::new(Self {
            values: Vec::new(),
            thread: Some(ThreadWake {
                worker: std::thread::current(),
                poller: None,
            }),
        })
    }
}

impl SchedulerWake {
    pub(super) fn notify_thread(&self) {
        let mut queue = self.lock();
        let thread = queue
            .get()
            .and_then(|q| q.thread.as_ref())
            .expect("thread waiter");
        thread.worker.unpark();
        if let Some(poller) = &thread.poller {
            poller.wake();
        }
    }

    pub(super) fn set_poller(&self, poller: Option<Arc<hirsel_core_net::Poller>>) {
        let mut queue = self.lock();
        queue
            .get()
            .and_then(|q| q.thread.as_mut())
            .expect("thread waiter")
            .poller = poller;
    }

    pub(super) fn has_poller(&self) -> bool {
        self.lock()
            .get()
            .and_then(|q| q.thread.as_ref())
            .is_some_and(|t| t.poller.is_some())
    }

    #[inline(never)]
    pub(super) fn lock(&self) -> Queue<'_> {
        let place = std::ptr::from_ref(self).addr() / 64 % PLACES.len();
        let place = PLACES[place].lock().unwrap_or_else(|e| e.into_inner());
        Queue {
            slot: &self.queue,
            place: std::mem::ManuallyDrop::new(place),
        }
    }

    /// The last pin owns whatever queue an opener left installed.
    pub(super) fn drop_queue(&mut self) {
        let queue = self.queue.get_mut().map_addr(|queue| queue & !KIND);
        if !queue.is_null() {
            // SAFETY: no other pin can reach the pointer any more.
            drop(unsafe { Box::from_raw(queue) });
        }
    }

    pub fn reserve(&self, outside: u32) {
        self.lock().open().values.reserve(outside as usize);
    }

    #[inline(never)]
    pub fn enqueue(&self, token: u64) {
        self.lock().open().values.push(token);
        self.pending.store(true, Ordering::Release);
    }

    pub fn withdraw(&self, token: u64) {
        if let Some(queue) = self.lock().get() {
            queue.values.retain(|&posted| posted != token);
        }
    }

    /// The owner has unregistered its token route and holds no outside job.
    /// A publisher that already owns a pin can still post a real token.
    pub fn release_empty(&self) {
        let mut slot = self.lock();
        if slot
            .get()
            .is_some_and(|q| q.thread.is_none() && q.values.is_empty())
        {
            slot.release();
        }
    }

    pub fn begin_port_drain(&self) {
        self.port.store(false, Ordering::Relaxed);
    }

    pub fn has_pending(&self) -> bool {
        self.tokens_pending() || self.port.load(Ordering::Acquire)
    }

    pub fn tokens_pending(&self) -> bool {
        self.pending.load(Ordering::Acquire)
    }

    pub fn capture(&self, spare: impl FnOnce() -> Vec<u64>) -> Option<Vec<u64>> {
        if !self.pending.swap(false, Ordering::Acquire) {
            return None;
        }
        let spare = spare();
        let mut slot = self.lock();
        let queue = slot.get()?;
        Some(std::mem::replace(&mut queue.values, spare))
    }

    pub fn take_if_pending(&self, token: u64) -> bool {
        self.tokens_pending() && self.take(token)
    }

    pub fn take(&self, token: u64) -> bool {
        self.pending.store(false, Ordering::Release);
        let mut slot = self.lock();
        let Some(queue) = slot.get() else {
            return false;
        };
        let found = queue.values.contains(&token);
        queue.values.clear();
        found
    }

    pub fn clear_alone(&self) {
        self.pending.store(false, Ordering::Release);
        if let Some(queue) = self.lock().get() {
            queue.values.clear();
        }
    }
}
