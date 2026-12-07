use super::*;

pub fn has_retaining() -> bool {
    crate::shards::retaining()
        || returns::orphaned_pending()
        || RETAINING_HEAPS.load(Ordering::Relaxed) != 0
}

/// Return every retained slab's and dedicated page's native pages to the
/// host. A worker calls this after an `idle_wait` that found nothing, or
/// before it parks without a poller.
#[cfg_attr(hirsel_runtime_size, optimize(size))]
pub fn purge() {
    returns::purge();
    crate::shards::purge().unwrap_or_else(|_| host_memory());
    if RETAINING_HEAPS.load(Ordering::Relaxed) == 0 {
        return;
    }
    let heaps = std::mem::take(
        &mut *RETAINING
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner),
    );
    RETAINING_HEAPS.fetch_sub(heaps.len(), Ordering::Relaxed);
    // Returns list the heap while holding its page cache, so release
    // the list lock before taking any cache lock.
    for heap in heaps {
        let mut cache = heap
            .cache()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        cache.listed = false;
        cache.purge_slabs();
        while let Some(oldest) = cache.dedicated.remove_oldest() {
            cache.dedicated.purge(oldest);
        }
    }
}

impl Heap {
    /// Return attached size-class spares when the worker releases its idle caches.
    ///
    /// # Safety
    /// The caller has exclusive context custody. The heap is open.
    pub unsafe fn release_spares(&self) {
        // SAFETY: only this custodian consumes returns or changes the head lists.
        unsafe { self.collect_returns() };
        let mut local = Local(self);
        let Some(state) = local.pages() else {
            return;
        };
        for kind in 0..NATIVE_KINDS {
            for bin in 0..SLAB_BINS {
                // SAFETY: an empty head has no outstanding slots, including
                // foreign returns. Detach it from both lists before disposal.
                unsafe {
                    if let Some(page) = state.heads[kind][bin]
                        && (*page.as_ref().slots.get()).live == 0
                    {
                        release::unlist(state, page);
                        state.unlink(page, Page::class(page));
                        Page::dispose(page);
                    }
                }
            }
        }
    }
}
