//! Heap access through the executing task's custody and allocation observers.
pub(crate) mod custody;
pub mod idle;
use crate::{
    Context,
    task_heap::{Heap, Observation},
};
pub(crate) use idle::idle_wait;
use std::{ptr::NonNull, sync::Arc};

struct HeapObservation;
impl Observation for HeapObservation {
    fn allocated(&self, _pointer: NonNull<u8>, _bytes: usize) {
        #[cfg(all(
            feature = "allocation-count",
            any(
                feature = "unit-check",
                feature = "charge-observation",
                feature = "prof"
            )
        ))]
        crate::allocation_count::allocated();
        crate::backing_observation::observe!(allocate, _pointer.as_ptr(), _bytes, TaskHeap);
    }
    fn resized(&self, _pointer: NonNull<u8>, _old: usize, _bytes: usize) {
        crate::backing_observation::observe!(resize, _pointer.as_ptr(), _old, _bytes);
    }
    fn freed(&self, _pointer: NonNull<u8>, _bytes: usize) {
        crate::backing_observation::observe!(free, _pointer.as_ptr(), _bytes);
    }
}

pub fn new_heap() -> Arc<Heap> {
    Arc::new(Heap::new(custody::current(), &HeapObservation))
}

/// Allocator custody for helper turns in one Place. A heap can still have
/// live slots when its turn ends. Those slots pin their pages and payers.
pub(crate) struct HelperHeaps(std::sync::Mutex<Vec<Arc<Heap>>>);

impl HelperHeaps {
    pub(crate) const fn new() -> Self {
        Self(std::sync::Mutex::new(Vec::new()))
    }

    /// # Safety
    /// All task contexts must detach from the heap before the turn returns.
    pub(crate) unsafe fn with_heap<T>(
        &self,
        workers: usize,
        turn: impl FnOnce(&Arc<Heap>) -> T,
    ) -> T {
        let idle = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .pop();
        let heap = idle.unwrap_or_else(new_heap);
        let result = turn(&heap);
        let mut stock = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if stock.len() < workers {
            stock.push(heap);
        } else {
            drop(stock);
            // SAFETY: the turn returned custody. Foreign slots keep their pages.
            unsafe { heap.close() };
        }
        result
    }
}

impl Drop for HelperHeaps {
    fn drop(&mut self) {
        for heap in self
            .0
            .get_mut()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .drain(..)
        {
            // SAFETY: a stocked heap has no dispatcher.
            unsafe { heap.close() };
        }
    }
}

#[cfg(target_os = "linux")]
pub(crate) fn allocate_buffer(
    context: &Context,
    head: Option<usize>,
    size: usize,
) -> Option<NonNull<u8>> {
    // SAFETY: the issuer owns this context and admitted its file buffer before publication.
    let payload = unsafe {
        crate::host::file_buffers::allocate(
            || (context.heap(), unsafe { context.current.payer() }),
            head,
            size,
        )
    }?;
    #[cfg(all(
        feature = "allocation-count",
        not(any(
            feature = "unit-check",
            feature = "charge-observation",
            feature = "prof"
        ))
    ))]
    crate::allocation_count::allocated();
    Some(payload)
}
/// Only Linux backs a file buffer from the file ring's registered range.
#[cfg(not(target_os = "linux"))]
pub(crate) fn allocate_buffer(_: &Context, _: Option<usize>, _: usize) -> Option<NonNull<u8>> {
    None
}
