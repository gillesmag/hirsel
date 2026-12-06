//! PACK-14 runtime handle, slot, worker-borrow, and continuation/Unit pin hooks.
//!
//! `hirsel-core-rt` does not link `hirsel-code`; a pack host (`hirsel-pack`)
//! registers its [`CodeOps`] implementation here. `code.bind(f)` of an entry outside
//! every pool's text band gives a bit-0 tagged descriptor pointer (`ptr | 1`) with
//! process-lifetime backing, so it works in standalone binaries without a pack host.
#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unreachable
)]

use crate::code::{custody::Owner, ops};
use std::ptr;

/// Promote all active worker borrows belonging to `task` into owning [`CodePin`]s
/// on `task` before the task leaves worker custody (suspension or migration).
#[inline]
pub(crate) unsafe fn promote_worker_borrows(task: *mut crate::tasks::Task) {
    if task.is_null() {
        return;
    }
    let Some(ops) = ops() else {
        return;
    };
    // SAFETY: caller owns `task` during the switch off the worker.
    unsafe {
        (ops.promote_borrows)(
            crate::tasks::Task::dispatch_owner(task),
            &mut (*task).code_pins,
        );
    }
}

/// Release stale unborrowed rows in the current worker's private dispatch table.
#[inline]
pub fn worker_park() {
    if let Some(ops) = ops() {
        // SAFETY: registered pack host callback.
        unsafe { (ops.worker_park)() };
    }
}

/// LoadError::Unsupported tag (index 10 + 1 = 11 in core/code.hirsel).
const LOAD_UNSUPPORTED: u8 = 11;
/// ActivateError::Capacity tag (3 in core/code.hirsel).
const ACTIVATE_CAPACITY: u8 = 3;

/// `code.bind(f)`: produce a `Code[F]` handle for the PROG-9 descriptor `descriptor`.
/// A process-lifetime PACK-15 adapter uses a tagged descriptor. A loaded
/// descriptor must match its image's callable entry record. Refusal returns null.
/// A descriptor naming unloaded text still stops the process.
///
/// # Safety
/// `descriptor` points to a live PROG-9 descriptor `{code, length, revision, id...}`.
/// For a standalone function outside any registered image, the compiler supplies
/// its static PACK-15 descriptor.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_code_bind(descriptor: *const u8) -> *mut u8 {
    if descriptor.is_null() {
        return ptr::null_mut();
    }
    // SAFETY: word zero of every PROG-9 descriptor is the distance to its code.
    let entry = unsafe { crate::code::code_of(descriptor) };
    let Some(band) = crate::code::text(entry) else {
        for (_, band) in crate::code::pools() {
            if (band.data_low..band.data_high).contains(&descriptor.addr()) {
                return ptr::null_mut();
            }
            // SAFETY: the pool supplied this lookup and its loader together.
            if unsafe { (band.prelinked_bind)(band.loader, entry, descriptor.addr()) }
                == Some(false)
            {
                return ptr::null_mut();
            }
        }
        return (descriptor.addr() | 1) as *mut u8;
    };
    // SAFETY: `bind` takes the loader it was registered with.
    let handle = unsafe { (band.bind)(band.loader, entry, descriptor.addr()) };
    if handle.is_null() {
        // SAFETY: the registered lookup retains a live image through the check.
        if unsafe { (band.pin)(band.loader, entry) }.is_none() {
            eprintln!("hirsel: code.bind named the entry {entry:#x} of an unloaded image");
            std::process::abort();
        }
        return ptr::null_mut();
    }
    unsafe { Owner::Code.acquire(handle) };
    handle
}

/// `code.load[F](loader, key, entry_id)`: validate and load a typed entry.
///
/// # Safety
/// Pointer arguments must be valid for their respective byte counts.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_code_load(
    loader: u64,
    key: *const u8,
    entry_id: *const u8,
    sig: *const u8,
    waits: u8,
    out_code: *mut *mut u8,
    out_word: *mut u64,
    out_bytes: *mut u8,
) -> u8 {
    let Some(ops) = ops() else {
        return LOAD_UNSUPPORTED;
    };
    // SAFETY: caller provides 32-byte key/entry_id/sig buffers and output pointers.
    unsafe {
        let status = (ops.load_by_key)(
            loader,
            key.cast::<[u8; 32]>(),
            entry_id.cast::<[u8; 32]>(),
            sig.cast::<[u8; 32]>(),
            waits,
            out_code,
            out_word,
            out_bytes,
        );
        if status == 0 {
            Owner::Code.acquire(*out_code);
        }
        status
    }
}

/// `code.share(c)`: retain one more counted `Code[F]` handle.
///
/// # Safety
/// `code` is a live `Code[F]` handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_code_share(code: *mut u8) -> *mut u8 {
    if code.is_null() || (code.addr() & 1 != 0) {
        return code;
    }
    match ops() {
        // SAFETY: `code` is a live dynamic handle.
        Some(ops) => {
            let shared = unsafe { (ops.code_share)(code) };
            Owner::Code.acquire(shared);
            shared
        }
        None => code,
    }
}

/// Drop one `Code[F]` handle.
///
/// # Safety
/// `code` is an owned `Code[F]` handle or null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_code_drop(code: *mut u8) {
    if code.is_null() || (code.addr() & 1 != 0) {
        return;
    }
    if let Some(ops) = ops() {
        // SAFETY: `code` is an owned dynamic handle.
        Owner::Code.transfer(code);
        unsafe { (ops.code_drop)(code) };
    }
}

/// `code.slot[F](loader)`: create an empty version-0 `CodeSlot[F]`.
///
/// # Safety
/// `loader` is a host-issued `Loader` capability handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_code_slot_new(loader: u64) -> *mut u8 {
    match ops() {
        // SAFETY: registered pack host callback.
        Some(ops) => {
            let slot = unsafe { (ops.slot_new)(loader) };
            Owner::Slot.acquire(slot);
            slot
        }
        None => ptr::null_mut(),
    }
}

/// Drop one `CodeSlot[F]` handle.
///
/// # Safety
/// `slot` is an owned `CodeSlot[F]` handle or null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_code_slot_drop(slot: *mut u8) {
    if slot.is_null() {
        return;
    }
    if let Some(ops) = ops() {
        // SAFETY: `slot` is an owned slot handle.
        Owner::Slot.transfer(slot);
        unsafe { (ops.slot_drop)(slot) };
    }
}

/// `code.activate(mut s, expected, c)`: linearised slot update.
///
/// # Safety
/// `slot`, `code`, and `out_version` are valid for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_code_activate(
    slot: *mut u8,
    expected: u64,
    code: *mut u8,
    out_version: *mut u64,
) -> u8 {
    let Some(ops) = ops() else {
        return ACTIVATE_CAPACITY;
    };
    if slot.is_null() || code.is_null() {
        return ACTIVATE_CAPACITY;
    }
    // SAFETY: registered pack host callback.
    unsafe { (ops.slot_activate)(slot, expected, code, out_version) }
}

/// Begin `code.dispatch(slot, ...)`: borrow worker-cached generation, or return null if empty.
///
/// # Safety
/// `slot` is a live `CodeSlot[F]` handle and `out_token` is writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_code_dispatch_begin(
    slot: *mut u8,
    out_token: *mut u64,
) -> *mut u8 {
    if slot.is_null() {
        return ptr::null_mut();
    }
    let Some(ops) = ops() else {
        return ptr::null_mut();
    };
    // SAFETY: the current worker owns the mounted task for this dispatch.
    let task = unsafe { crate::tasks::Task::dispatch_owner(crate::tasks::current_task()) };
    // SAFETY: registered pack host callback.
    unsafe { (ops.dispatch_begin)(slot, task, out_token) }
}

/// End `code.dispatch(slot, ...)`: release worker borrow or promoted continuation pin.
///
/// # Safety
/// `token` was produced by a matching `hirsel_core_code_dispatch_begin`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_code_dispatch_end(token: u64) {
    let Some(ops) = ops() else {
        return;
    };
    // Fast path: release active borrow on current worker.
    // SAFETY: registered pack host callback.
    if unsafe { (ops.dispatch_end)(token) } {
        return;
    }
    // Promoted path: the task suspended or migrated; drop the owning pin on `Task`.
    let task = crate::tasks::current_task();
    if !task.is_null() {
        // SAFETY: `task` is the currently running task on this thread.
        let pins = unsafe { &mut (*task).code_pins };
        if let Some(pos) = pins.iter().rposition(|(id, _)| *id == token) {
            pins.swap_remove(pos);
        }
    }
}

#[inline]
unsafe fn descriptor_of(code: *mut u8) -> *const u8 {
    if code.is_null() {
        return ptr::null();
    }
    if code.addr() & 1 != 0 {
        (code.addr() & !1) as *const u8
    } else {
        // Dynamic CodeHeader: offset 0 = distance to the entry, offset 8 = descriptor.
        // SAFETY: live dynamic `CodeHeader` has `descriptor` at word 1.
        unsafe { code.cast::<usize>().add(1).read() as *const u8 }
    }
}

/// `code.identity(c)`: write `{ptr, len, cap=0}` Bytes carrier anchored in `c`.
///
/// # Safety
/// `code` is live and `out_bytes` points to a 24-byte aligned `Bytes` slot.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_code_identity(code: *mut u8, out_bytes: *mut u8) {
    // SAFETY: `code` is a live handle and `out_bytes` is a 24-byte `Bytes` carrier.
    unsafe {
        let desc = descriptor_of(code);
        let out = out_bytes.cast::<[u64; 3]>();
        if desc.is_null() {
            out.write([0, 0, 0]);
            return;
        }
        let len = desc.cast::<u64>().add(1).read();
        let data = if len == 0 {
            0
        } else {
            desc.add(24).addr() as u64
        };
        out.write([data, len, 0]);
    }
}

/// `code.revision(c)`: write `{ptr, len=32, cap=0}` and return 1 if revision is
/// present, else return 0 (`None`).
///
/// # Safety
/// `code` is live and `out_bytes` points to a 24-byte aligned `Bytes` slot.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_code_revision(code: *mut u8, out_bytes: *mut u8) -> u8 {
    // SAFETY: `code` is a live handle and `out_bytes` is a 24-byte `Bytes` carrier.
    unsafe {
        let desc = descriptor_of(code);
        if desc.is_null() {
            return 0;
        }
        // Word two is the distance to the carrier: a length, then the bytes.
        let carrier = desc
            .wrapping_offset(desc.cast::<isize>().add(2).read())
            .cast::<u64>();
        let len = carrier.read();
        if len == 0 {
            return 0;
        }
        out_bytes
            .cast::<[u64; 3]>()
            .write([carrier.add(1).addr() as u64, len, 0]);
        1
    }
}
