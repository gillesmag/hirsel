//! One native growth boundary shared by all emitted sequence sites. Physical
//! reuse changes neither full-new admission nor install-before-original-refund.
use crate::{Context, block, task_heap};
use hirsel_core_layout::abi_layout;
use hirsel_rt_kernel::funding::Payer;
use hirsel_rt_kernel::limit::Capacity;
use std::ptr::NonNull;

/// # Safety
/// Exclusive data and nonzero capacity words; length may be uninitialized.
/// Kind, alignment, moved prefix and both charges are exact FORM operands.
/// Static, fixed, resource and region storage cannot reach this. `stride` is the
/// element's native size, so the old carrier's capacity times `stride` is its
/// native payload. Small byte buffers can use spare room in their slab slot.
/// From the shared threshold upward a dedicated backing may also extend.
#[allow(clippy::too_many_arguments)]
pub(crate) unsafe fn grow_cold(
    context: &Context,
    carrier: *mut u8,
    bytes: usize,
    align: usize,
    stride: u64,
    charge: u64,
    capacity: u64,
    moved: usize,
    refund: u64,
    overflow: bool,
    kind: u8,
) -> Result<NonNull<u8>, Capacity> {
    // SAFETY: this is the capacity word of the caller's live carrier.
    let old_capacity = unsafe { carrier.add(16).cast::<u64>().read() };
    let reuse = old_capacity.saturating_mul(stride) >= abi_layout::GROW_CALL_MIN_PAYLOAD_BYTES;
    // SAFETY: forwarded from the caller.
    unsafe {
        replace(
            context, carrier, bytes, align, charge, capacity, moved, refund, overflow, kind, reuse,
        )
    }
}

/// # Safety
/// As for `grow_cold`; `reuse` permits growing the backing in place.
#[allow(clippy::too_many_arguments)]
#[inline(always)]
pub(crate) unsafe fn replace(
    context: &Context,
    carrier: *mut u8,
    bytes: usize,
    align: usize,
    charge: u64,
    capacity: u64,
    moved: usize,
    refund: u64,
    overflow: bool,
    kind: u8,
    reuse: bool,
) -> Result<NonNull<u8>, Capacity> {
    // SAFETY: the consuming carrier owns its data pointer and the live slot.
    let old = unsafe { NonNull::new_unchecked(carrier.cast::<*mut u8>().read()) };
    let payer = context.payer();
    block::admit_storage(payer, (!overflow).then_some(charge))?;
    // A frame record keeps the old charge until the replacement is published.
    let framed = context.frame_lists.contains(old);
    // Memcheck tracks requested extents and lacks per-slot resize metadata.
    #[cfg(not(feature = "memcheck"))]
    if kind == block::PLAIN
        && bytes <= abi_layout::GROW_SLAB_MAX_PAYLOAD_BYTES as usize
        && !framed
        && let Some(original) = unsafe {
            hirsel_rt_kernel::task_heap::release::try_reassign_plain_slab(old, payer, bytes, align)
        }
    {
        unsafe {
            hirsel_rt_kernel::task_heap::Page::own_raw(old, charge, block::free);
            carrier.add(16).cast::<u64>().write(capacity);
        }
        original.settle_in(context.limit_record(), refund);
        return Ok(old);
    }
    // SAFETY: the caller owns the carrier and the full charge was admitted.
    Ok(unsafe {
        replace_backing(
            context, carrier, old, payer, framed, charge, bytes, align, capacity, moved, refund,
            kind, reuse,
        )
    })
}

/// # Safety
/// As for `replace`, after admission. `framed` says `old` has a frame record.
#[allow(clippy::too_many_arguments)]
#[inline(never)]
unsafe fn replace_backing(
    context: &Context,
    carrier: *mut u8,
    old: NonNull<u8>,
    payer: Payer,
    framed: bool,
    charge: u64,
    bytes: usize,
    align: usize,
    capacity: u64,
    moved: usize,
    refund: u64,
    kind: u8,
    reuse: bool,
) -> NonNull<u8> {
    if reuse
        && !framed
        && unsafe {
            let heap = context.heap.get_or_init(crate::task_heap::new_heap);
            hirsel_rt_kernel::task_heap::release::try_grow_in_place(
                heap, old, payer, bytes, align, kind,
            )
        }
    {
        unsafe {
            hirsel_rt_kernel::task_heap::Page::own_raw(old, charge, block::free);
            carrier.add(16).cast::<u64>().write(capacity);
        }
        payer.settle_in(context.limit_record(), refund);
        return old;
    }
    let replacement = context.admitted(payer, charge, || {
        crate::task_heap::allocate(context, payer, bytes, align, kind, reuse)
    });
    // SAFETY: the new slot is disjoint and large enough for the retained
    // elements. Install the carrier before publishing the old payer's refund.
    unsafe {
        hirsel_rt_kernel::task_heap::Page::own_raw(replacement, charge, block::free);
        std::ptr::copy_nonoverlapping(old.as_ptr(), replacement.as_ptr(), moved);
        carrier.cast::<*mut u8>().write(replacement.as_ptr());
        carrier.add(16).cast::<u64>().write(capacity);
        if framed {
            let (payer, _) = context.frame_lists.remove(old).unwrap();
            unsafe { hirsel_rt_kernel::funding::Payer::from_current(payer.as_ptr()) }
                .settle_in(context.limit_record(), refund);
        } else {
            block::free_in(context, old, refund);
        }
    }
    replacement
}
