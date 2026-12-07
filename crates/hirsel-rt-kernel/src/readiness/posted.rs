//! A provider token, an outstanding host job or a Unit's own resources open
//! the port's one optional extension.
use super::SchedulerWake;
use std::sync::{Arc, Mutex, MutexGuard, atomic::Ordering};

/// One lock per Place of ports, selected by port address. A port's extension
/// pointer and the provider queue behind it are touched only under its Place
/// lock, so a publisher holding a late pin never reads a queue its owner
/// released. A kept extension is also read without it.
static PLACES: [Mutex<()>; 64] = [const { Mutex::new(()) }; 64];

pub(super) struct Queue<'a> {
    slot: &'a std::sync::atomic::AtomicPtr<Extension>,
    place: std::mem::ManuallyDrop<MutexGuard<'static, ()>>,
}

impl Drop for Queue<'_> {
    #[inline(never)]
    fn drop(&mut self) {
        // SAFETY: the guard is dropped here and nowhere else.
        unsafe { std::mem::ManuallyDrop::drop(&mut self.place) }
    }
}

/// The slot's low bits that name the allocation kind and never change.
pub(super) const KIND: usize = 0b11;
/// Set once the extension serves its Unit: it then stays until the last pin.
const KEPT: usize = 0b100;
const TAGS: usize = KIND | KEPT;
const _: () = assert!(align_of::<Extension>() > TAGS);

impl Queue<'_> {
    #[inline(never)]
    fn get(&mut self) -> Option<&mut Extension> {
        let queue = self.slot.load(Ordering::Relaxed);
        // SAFETY: the Place lock excludes every other reader and the release.
        unsafe { queue.map_addr(|queue| queue & !TAGS).as_mut() }
    }

    #[inline(never)]
    fn open(&mut self) -> &mut Extension {
        if self.get().is_none() {
            self.put(Box::into_raw(Box::default()));
        }
        // SAFETY: as in get; the slot holds a queue.
        unsafe { self.get().unwrap_unchecked() }
    }

    fn put(&mut self, queue: *mut Extension) -> *mut Extension {
        let tags = self.slot.load(Ordering::Relaxed).addr() & TAGS;
        let previous = self
            .slot
            .swap(queue.map_addr(|queue| queue | tags), Ordering::Relaxed);
        previous.map_addr(|queue| queue & !TAGS)
    }

    pub(super) fn install(&mut self, queue: Box<Extension>) {
        self.release();
        self.put(Box::into_raw(queue));
    }

    #[inline(never)]
    fn release(&mut self) {
        debug_assert_eq!(self.slot.load(Ordering::Relaxed).addr() & KEPT, 0);
        let queue = self.put(std::ptr::null_mut());
        if !queue.is_null() {
            // SAFETY: an opener installed this box; the lock makes this the
            // only release.
            drop(unsafe { Box::from_raw(queue) });
        }
    }
}

#[repr(C)]
pub(crate) struct Extension {
    /// Host work this waiter depends on whose ready is still to come (a
    /// queued or running sync). It drops only after that ready is pushed, so
    /// a waiter that reads zero and then no pending ready is quiescent. The
    /// drop to zero notifies the waiter, which may have taken the ready and
    /// parked while the count was still one. Through the pool's seam, so the
    /// pool checker schedules that drop against the waiter's park.
    outside: crate::unit::atomics::AtomicU32,
    /// Deadline, socket and worker-local state, installed once its Unit
    /// keeps this. The Unit's port release frees it, so a port without a
    /// Unit never links that destructor.
    unit: std::sync::atomic::AtomicPtr<crate::units::UnitExtensions>,
    values: Vec<u64>,
    thread: Option<ThreadWake>,
}

struct ThreadWake {
    worker: Arc<crate::host::park::Parker>,
    poller: Option<Arc<hirsel_rt_reactor::Poller>>,
}

impl Default for Extension {
    fn default() -> Self {
        Self {
            values: Vec::new(),
            thread: None,
            outside: crate::unit::atomics::AtomicU32::new(0),
            unit: std::sync::atomic::AtomicPtr::new(std::ptr::null_mut()),
        }
    }
}

impl Extension {
    pub(super) fn for_thread() -> Box<Self> {
        let mut extension = Box::<Self>::default();
        extension.thread = Some(ThreadWake {
            worker: crate::host::park::current(),
            poller: None,
        });
        extension
    }

    pub(crate) fn unit(&self) -> Option<&crate::units::UnitExtensions> {
        // SAFETY: an installed Unit extension lives as long as this one.
        unsafe { self.unit.load(Ordering::Acquire).as_ref() }
    }

    #[cold]
    #[inline(never)]
    pub(crate) fn install_unit(&self) -> &crate::units::UnitExtensions {
        let fresh = Box::into_raw(Box::default());
        let installed = self.unit.compare_exchange(
            std::ptr::null_mut(),
            fresh,
            Ordering::AcqRel,
            Ordering::Acquire,
        );
        // SAFETY: the winner's box lives as long as this extension.
        unsafe {
            if let Err(installed) = installed {
                drop(Box::from_raw(fresh));
                return &*installed;
            }
            &*fresh
        }
    }
}

impl SchedulerWake {
    #[expect(clippy::expect_used, reason = "only a thread waiter is notified")]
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

    #[expect(clippy::expect_used, reason = "only a thread waiter takes a poller")]
    pub(super) fn set_poller(&self, poller: Option<Arc<hirsel_rt_reactor::Poller>>) {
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

    /// The last pin owns whatever extension an opener left installed.
    pub(super) fn drop_queue(&mut self) {
        let queue = self.queue.get_mut().map_addr(|queue| queue & !TAGS);
        if !queue.is_null() {
            // SAFETY: no other pin can reach the pointer any more.
            drop(unsafe { Box::from_raw(queue) });
        }
    }

    /// The Unit extension the last pin frees with its port.
    pub(crate) fn take_unit(&mut self) -> Option<Box<crate::units::UnitExtensions>> {
        let queue = self.queue.get_mut().map_addr(|queue| queue & !TAGS);
        // SAFETY: the last pin owns the extension and the box install_unit left.
        unsafe {
            let unit = std::mem::replace(queue.as_mut()?.unit.get_mut(), std::ptr::null_mut());
            (!unit.is_null()).then(|| Box::from_raw(unit))
        }
    }

    /// The extension its Unit keeps, read without the Place lock.
    pub(crate) fn kept(&self) -> Option<&Extension> {
        let slot = self.queue.load(Ordering::Acquire);
        // SAFETY: only the last pin's drop frees a kept extension.
        (slot.addr() & KEPT != 0).then(|| unsafe { &*slot.map_addr(|slot| slot & !TAGS) })
    }

    #[cold]
    #[inline(never)]
    #[expect(clippy::expect_used, reason = "the KEPT tag was stored just above")]
    pub(crate) fn keep(&self) -> &Extension {
        let mut queue = self.lock();
        queue.open();
        let slot = queue.slot.load(Ordering::Relaxed);
        queue
            .slot
            .store(slot.map_addr(|slot| slot | KEPT), Ordering::Release);
        drop(queue);
        self.kept().expect("kept extension")
    }

    /// The installed extension. Only its owner releases one that is not
    /// kept, and never while an outside job is open.
    fn opened(&self) -> Option<&Extension> {
        let slot = self.queue.load(Ordering::Acquire);
        // SAFETY: as above; the caller is the owner or holds an outside job.
        unsafe { slot.map_addr(|slot| slot & !TAGS).as_ref() }
    }

    #[expect(clippy::expect_used, reason = "open installs the extension")]
    pub fn begin_outside(&self) {
        self.lock().open();
        let count = self
            .opened()
            .expect("opened")
            .outside
            .fetch_add(1, Ordering::SeqCst)
            + 1;
        self.lock().open().values.reserve(count as usize);
    }

    #[expect(clippy::expect_used, reason = "begin_outside opened it")]
    pub fn finish_outside(&self) {
        let opened = self.opened().expect("outside job");
        if opened.outside.fetch_sub(1, Ordering::SeqCst) == 1 {
            self.notify();
        }
    }

    pub fn outside(&self) -> bool {
        self.opened()
            .is_some_and(|opened| opened.outside.load(Ordering::SeqCst) != 0)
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
            && slot.slot.load(Ordering::Relaxed).addr() & KEPT == 0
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
