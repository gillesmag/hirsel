//! Return accounting and destruction for task-heap pages.
use super::{Page, PagePointer};
use crate::returns::{Batch, Inbox, Queue};
use std::{
    ptr::NonNull,
    sync::atomic::{AtomicUsize, Ordering},
};

// SAFETY: a published slot retains its page until the collecting worker
// releases the slot count. Page descriptors never move while slots are live.
unsafe impl crate::returns::Page for Page {
    fn inbox(&self) -> &Inbox<Self> {
        &self.returned
    }
}

#[cfg(feature = "unit-check")]
thread_local! {
    pub(super) static BEFORE_PUBLISH: std::cell::RefCell<Option<Box<dyn FnOnce()>>> =
        const { std::cell::RefCell::new(None) };
}

/// Arrivals after the heap seals go here. Many workers may take batches;
/// only their atomic live-count decrements touch a sealed page.
static ORPHANED: Queue<Page> = Queue::new();

pub(super) fn orphaned_pending() -> bool {
    ORPHANED.pending()
}

pub fn purge() {
    // SAFETY: the orphan inbox stays open and serves sealed heaps.
    unsafe { retire(ORPHANED.take()) };
}

/// # Safety
/// The caller transfers a cleaned slot and its live count to the owning page.
pub(super) unsafe fn publish(page: PagePointer, payload: NonNull<u8>) {
    unsafe {
        let header = page.as_ref();
        header
            .returned
            .publish(&header.heap.returned, &ORPHANED, page, payload, || {
                #[cfg(feature = "unit-check")]
                if let Some(pause) = BEFORE_PUBLISH.take() {
                    pause();
                }
            });
    }
}

/// # Safety
/// The batch belongs to sealed heaps whose former custodians no longer
/// access their slot counts or page links.
pub(super) unsafe fn retire(mut batch: Batch<Page>) {
    while let Some((page, mut slots)) = batch.pop() {
        while slots.pop().is_some() {
            // SAFETY: each slot owns one count. The seal precedes atomic
            // access. The final decrement acquires all previous returns.
            unsafe {
                let live = &raw mut (*page.as_ref().slots.get()).live;
                if AtomicUsize::from_ptr(live).fetch_sub(1, Ordering::AcqRel) == 1 {
                    Page::destroy(page);
                }
            }
        }
    }
}
