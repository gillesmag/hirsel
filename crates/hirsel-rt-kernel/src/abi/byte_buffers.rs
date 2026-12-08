use crate::{Context, object_abi::Allocation};
use std::ptr::NonNull;

/// Admit a small byte buffer, with physical backing for one second buffer.
/// # Safety
/// Context is live and task-exclusive. The nonempty buffer has the given charge.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_alloc_byte_head(
    context: *const Context,
    bytes: usize,
    charge: u64,
    overflow: bool,
) -> Allocation {
    crate::split_bytes::key(unsafe { &*context }, bytes, (!overflow).then_some(charge)).into()
}

/// Admit a byte buffer, using unused backing beside a lent head when it fits.
/// # Safety
/// Context is live and task-exclusive. A nonnull head belongs to a live
/// exclusively lent Bytes carrier with nonzero capacity.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_alloc_byte_tail(
    context: *const Context,
    head: *mut u8,
    bytes: usize,
    charge: u64,
    overflow: bool,
) -> Allocation {
    unsafe {
        crate::split_bytes::tail(
            &*context,
            NonNull::new(head),
            bytes,
            (!overflow).then_some(charge),
        )
    }
    .into()
}

fn allocate_file_bytes(
    context: &Context,
    head: Option<usize>,
    bytes: usize,
    charge: u64,
    overflow: bool,
) -> Allocation {
    let payer = unsafe { context.current.payer() };
    if let Err(e) = crate::block::admit_storage(payer, (!overflow).then_some(charge)) {
        return Err(e).into();
    }
    if let Some(slot) = crate::task_heap::executing::allocate_buffer(context, head, bytes) {
        unsafe { crate::task_heap::Page::own_raw(slot, charge, crate::block::free) };
        return Ok(slot).into();
    }
    Ok(crate::block::allocate_guest(
        context,
        payer,
        charge,
        bytes,
        4096,
        crate::block::PLAIN,
    ))
    .into()
}

/// # Safety
/// Context is live and exclusively held by this task.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_alloc_file_buffer(
    context: *const Context,
    bytes: usize,
    charge: u64,
    overflow: bool,
) -> Allocation {
    allocate_file_bytes(unsafe { &*context }, None, bytes, charge, overflow)
}

/// # Safety
/// Context is live and task-exclusive. Head identifies the lent first byte
/// buffer, or is null for an empty carrier.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_alloc_file_partner(
    context: *const Context,
    head: *mut u8,
    bytes: usize,
    charge: u64,
    overflow: bool,
) -> Allocation {
    allocate_file_bytes(
        unsafe { &*context },
        Some(head.addr()),
        bytes,
        charge,
        overflow,
    )
}

/// # Safety
/// For a nonzero length the caller has exclusive access to the whole region.
#[unsafe(no_mangle)]
#[inline(never)]
pub unsafe extern "C" fn hirsel_core_ct_erase(storage: *mut u8, len: u64) {
    for index in 0..len as usize {
        // SAFETY: each index is inside the exclusively held region.
        unsafe { storage.add(index).write_volatile(0) };
    }
    core::sync::atomic::compiler_fence(core::sync::atomic::Ordering::SeqCst);
}

/// # Safety
/// The context is live; bytes and charge describe a nonempty fixed byte buffer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_alloc_private_bytes(
    context: *const Context,
    bytes: usize,
    charge: u64,
    overflow: bool,
) -> Allocation {
    let context = unsafe { &*context };
    let result = crate::block::allocate(
        context,
        context.payer(),
        (!overflow).then_some(charge),
        bytes,
        8,
        hirsel_core_layout::abi_layout::NATIVE_PRIVATE_BYTES,
    );
    if let Ok(payload) = result {
        // SAFETY: this size class reserves a word between payer and payload.
        unsafe { payload.as_ptr().cast::<usize>().sub(1).write(bytes) };
    }
    result.into()
}
