//! A returned slot stays live until its custodian collects it. Producers
//! link slots in their page's inbox. The first producer links the page into
//! the heap's notification queue. Neither publication allocates.

use std::{
    cell::UnsafeCell,
    ptr::{self, NonNull},
    sync::atomic::{AtomicPtr, Ordering},
};

const CLOSED: usize = 1;

/// # Safety
/// Each page owns exactly one inbox at a stable address. Its returned slots pin
/// the page until the detached batch consumer releases their live counts.
/// A page address must be distinct from the closed sentinel.
pub unsafe trait Page: Sized {
    fn inbox(&self) -> &Inbox<Self>;
}

pub struct Inbox<P> {
    slots: AtomicPtr<u8>,
    next: UnsafeCell<*mut P>,
}

impl<P: Page> Default for Inbox<P> {
    fn default() -> Self {
        Self::new()
    }
}

impl<P: Page> Inbox<P> {
    pub const fn new() -> Self {
        Self {
            slots: AtomicPtr::new(ptr::null_mut()),
            next: UnsafeCell::new(ptr::null_mut()),
        }
    }

    /// # Safety
    /// The caller transfers an exclusive, pointer-aligned slot with room for
    /// a pointer. Its storage and page remain live until the consumer pops it.
    /// `self` is the inbox embedded in `page`; the heap owns its queue.
    /// The orphan queue remains open after heap closure and outlives every publisher.
    #[cold]
    #[inline(never)]
    pub unsafe fn publish(
        &self,
        heap: &Queue<P>,
        orphaned: &Queue<P>,
        page: NonNull<P>,
        payload: NonNull<u8>,
        before_publish: impl FnOnce(),
    ) {
        let address = payload.as_ptr();
        let mut head = self.slots.load(Ordering::Acquire);
        before_publish();
        loop {
            // SAFETY: until the CAS succeeds, only this producer can access
            // the returned slot's link. It never dereferences the previous link.
            unsafe {
                #[cfg(feature = "memcheck")]
                crate::allocation_check::link_access(payload, true);
                payload.cast::<*mut u8>().write(head);
                #[cfg(feature = "memcheck")]
                crate::allocation_check::link_access(payload, false);
            }
            match self.slots.compare_exchange_weak(
                head,
                address,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(prev) if prev.is_null() => {
                    // SAFETY: the first slot owns publication of the page.
                    // It pins the page until a notification consumer takes it.
                    unsafe { heap.notify(orphaned, page, self.next.get()) };
                    return;
                }
                Ok(_) => return,
                Err(current) => head = current,
            }
        }
    }
}

pub struct Queue<P>(AtomicPtr<P>);

impl<P: Page> Default for Queue<P> {
    fn default() -> Self {
        Self::new()
    }
}

impl<P: Page> Queue<P> {
    pub const fn new() -> Self {
        Self(AtomicPtr::new(ptr::null_mut()))
    }

    pub fn pending(&self) -> bool {
        !self.0.load(Ordering::Relaxed).is_null()
    }

    /// # Safety
    /// This producer owns the page's notification link, which is embedded
    /// in the page and pinned by its nonempty slot list.
    unsafe fn notify(&self, orphaned: &Queue<P>, page: NonNull<P>, next: *mut *mut P) {
        let address = page.as_ptr();
        let mut head = self.0.load(Ordering::Acquire);
        loop {
            if head.addr() == CLOSED {
                // SAFETY: this acquire sees the custodian's final slot counts.
                // The producer still owns the link and the orphan queue is open.
                unsafe { orphaned.notify(orphaned, page, next) };
                return;
            }
            // SAFETY: the previous consumer reads the link before it releases
            // the empty slot list that grants this producer custody of the link.
            unsafe { next.write(head) };
            match self
                .0
                .compare_exchange_weak(head, address, Ordering::AcqRel, Ordering::Acquire)
            {
                Ok(_) => return,
                Err(current) => head = current,
            }
        }
    }

    /// # Safety
    /// The queue stays open throughout this call.
    pub unsafe fn take(&self) -> Batch<P> {
        if self.pending() {
            Batch(self.0.swap(ptr::null_mut(), Ordering::Acquire))
        } else {
            Batch(ptr::null_mut())
        }
    }

    /// # Safety
    /// The custodian calls this once after its last plain access to any live count.
    pub unsafe fn close(&self) -> Batch<P> {
        Batch(
            self.0
                .swap(ptr::without_provenance_mut(CLOSED), Ordering::AcqRel),
        )
    }
}

pub struct Batch<P>(*mut P);

impl<P: Page> Batch<P> {
    pub fn pop(&mut self) -> Option<(NonNull<P>, Slots)> {
        // The detached notification pins the descriptor until this consumer
        // takes its outstanding slots.
        let page = NonNull::new(self.0)?;
        // SAFETY: only this consumer can read the page link while its slots
        // list stays nonempty. Clearing the list allows a new notification.
        let slots = unsafe {
            let inbox = page.as_ref().inbox();
            self.0 = inbox.next.get().read();
            inbox.slots.swap(ptr::null_mut(), Ordering::AcqRel)
        };
        Some((page, Slots(slots)))
    }
}

pub struct Slots(*mut u8);

impl Slots {
    pub fn pop(&mut self) -> Option<NonNull<u8>> {
        let payload = NonNull::new(self.0)?;
        // SAFETY: the acquire detach gave this consumer the slot and its link.
        // The original payer may have retired. Only the physical link is read.
        unsafe {
            #[cfg(feature = "memcheck")]
            crate::allocation_check::link_access(payload, true);
            self.0 = payload.cast::<*mut u8>().read();
            #[cfg(feature = "memcheck")]
            crate::allocation_check::link_access(payload, false);
        }
        Some(payload)
    }
}
