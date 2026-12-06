//! `task.widen` and `task.give_back` (MEM-19, L1): the two ways a live task
//! limit changes. Neither waits nor is a cancellation point; a refusal is the
//! value `Capacity`, recorded as a CAPACITY poll, and the credit to another
//! task is its REFUND event (MEM-20).
use super::*;

/// `admitted` is 1 on success; otherwise 0 and `available` is the refusal's room.
#[repr(C)]
pub struct Resize {
    pub admitted: u64,
    pub available: u64,
}

impl Resize {
    fn of(result: Result<(), Capacity>) -> Self {
        match result {
            Ok(()) => Self {
                admitted: 1,
                available: 0,
            },
            Err(Capacity { available, .. }) => Self {
                admitted: 0,
                available,
            },
        }
    }
}

/// `task.widen(mut h, bytes n)`: the holder pays `n` from its current limit
/// and the child's own limit grows by `n`. An ended child is left as it is.
/// A helper's limit is its own Unit's root, which no limit here funded.
/// # Safety
/// The caller's context is running and owns the live handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_widen(
    context: *mut Context,
    handle: *mut TaskHandle,
    bytes: u64,
) -> Resize {
    // SAFETY: the holder owns its context and the handle across the commit.
    unsafe {
        before_commit();
        let current = &(*context).current;
        if crate::units_lang::is_helper(handle) {
            return Resize::of(Err(capacity_refused(bytes, 0)));
        }
        let task = TaskHandle::mounted(handle);
        if (*task).state == State::Ended {
            return Resize::of(Ok(()));
        }
        Resize::of(current.widen(&(*(*task).running.context).current, bytes))
    }
}

/// `task.give_back(bytes n)`: the running task returns `n` bytes of its own
/// limit's room to the limit that funded it.
/// # Safety
/// The caller's context is running.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_give_back(context: *mut Context, bytes: u64) -> Resize {
    // SAFETY: the running task owns its context and its own records.
    unsafe {
        before_commit();
        Resize::of((*context).current.give_back(bytes))
    }
}

/// A host that funds a Unit's root limit from its own pool (a pack host for a
/// Place, which enforces the class line's `memory_bytes` as `ceiling`) grows
/// the running Unit's root limit by `bytes` from inside one of its operations.
/// # Safety
/// `context` is the Unit's running task context.
pub unsafe fn widen_unit_root(
    context: *mut Context,
    bytes: u64,
    ceiling: u64,
) -> Result<(), Capacity> {
    // SAFETY: as above.
    unsafe {
        before_commit();
        (*context).current.widen_unit_root(bytes, ceiling)
    }
}

/// The host takes `bytes` of the Unit root's unused room back to its pool.
/// # Safety
/// `context` is the Unit's running task context.
pub unsafe fn give_back_unit_root(context: *mut Context, bytes: u64) -> Result<(), Capacity> {
    // SAFETY: as above.
    unsafe {
        before_commit();
        (*context).current.give_back_unit_root(bytes)
    }
}
