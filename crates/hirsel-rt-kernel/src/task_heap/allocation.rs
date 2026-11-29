//! Allocate from the running task and release through its current heap.
use super::Heap;
use crate::{Context, funding::Payer};
use std::{ptr::NonNull, sync::Arc};
#[inline(always)]
pub fn allocate(
    context: &Context,
    payer: Payer,
    bytes: usize,
    align: usize,
    kind: u8,
    growable: bool,
) -> NonNull<u8> {
    let heap = context.heap.get_or_init(context.make_heap);
    // SAFETY: the executing context holds exclusive heap custody and the caller admitted this slot.
    let payload = unsafe { Heap::allocate(heap, payer, bytes, align, kind, growable) };
    #[cfg(all(
        feature = "allocation-count",
        not(any(
            feature = "unit-check",
            feature = "charge-observation",
            feature = "prof"
        ))
    ))]
    crate::allocation_count::allocated();
    #[cfg(any(feature = "unit-check", feature = "memcheck"))]
    unsafe {
        crate::checked_heap::allocated(payload, bytes.max(1))
    };
    payload
}
#[inline]
pub fn owns_heap(context: Option<&Context>, heap: &Arc<Heap>) -> bool {
    match context {
        Some(context) => context
            .heap
            .get()
            .is_some_and(|owner| Arc::ptr_eq(owner, heap)),
        None => unsafe { crate::tasks::running::current().as_ref() }
            .and_then(|task| unsafe { task.context.as_ref() })
            .and_then(|context| context.heap.get())
            .is_some_and(|owner| Arc::ptr_eq(owner, heap)),
    }
}
