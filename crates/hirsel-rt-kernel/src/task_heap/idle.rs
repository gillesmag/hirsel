use super::*;

pub fn has_retaining() -> bool {
    crate::shards::retaining()
        || returns::orphaned_pending()
        || RETAINING_HEAPS.load(Ordering::Relaxed) != 0
}

/// Return every retained slab's and dedicated page's native pages to the
/// host. A worker calls this after an `idle_wait` that found nothing, or
/// before it parks without a poller.
pub fn purge() {
    returns::purge();
    crate::shards::purge().unwrap_or_else(|_| host_memory());
    if RETAINING_HEAPS.load(Ordering::Relaxed) == 0 {
        return;
    }
    let heaps = std::mem::take(&mut *RETAINING.lock().unwrap());
    RETAINING_HEAPS.fetch_sub(heaps.len(), Ordering::Relaxed);
    // Returns list the heap while holding its page cache, so release
    // the list lock before taking any cache lock.
    for heap in heaps {
        let mut cache = heap.cache().lock().unwrap();
        cache.listed = false;
        cache.purge_slabs();
        while let Some(oldest) = cache.dedicated.remove_oldest() {
            cache.dedicated.purge(oldest);
        }
    }
}
