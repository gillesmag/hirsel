//! Construct task contexts with the executing scheduler's funding and heap.
use hirsel_rt_kernel::{Context, MapKeys, funding::Funding};

pub fn new(bytes: u64) -> Context {
    with_funding(crate::limit::Scheduler::root(bytes), default_keys())
}

pub(crate) fn default_keys() -> MapKeys {
    static DEFAULT_KEYS: std::sync::OnceLock<MapKeys> = std::sync::OnceLock::new();
    *DEFAULT_KEYS.get_or_init(|| hirsel_rt_kernel::map_keys(&[0; 16]))
}

pub(crate) fn with_funding(current: Funding, keys: MapKeys) -> Context {
    // SAFETY: the scheduler owns this domain and new_heap constructs a fresh task heap.
    unsafe { Context::with_funding(current, keys, crate::task_heap::new_heap) }
}

pub(crate) fn with_unit_heap(bytes: u64, keys: MapKeys) -> Context {
    let mut context = with_funding(crate::limit::Scheduler::root(bytes), keys);
    if let Some(heap) = crate::units::heap_for_context() {
        unsafe { context.share_heap(heap) };
    }
    context
}
