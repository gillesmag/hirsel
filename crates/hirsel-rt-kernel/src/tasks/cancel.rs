//! Task cancellation observation and delivery.
#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unreachable
)]

use super::*;

/// # Safety
/// The context and task belong to the running operation. Task may be null.
#[inline(always)]
pub(crate) unsafe fn cancel_pending_for(context: *mut Context, task: *mut Task) -> bool {
    // SAFETY: the operation pins its exclusive, aligned task context.
    let current = unsafe { NonNull::new_unchecked(context).as_ref() };
    let requested = if task.is_null() {
        &current.cancel_requested
    } else {
        // SAFETY: the active fiber pins the task.
        unsafe { cancel_flag(task) }
    };
    cancel_takes_effect(current, requested)
}

/// # Safety
/// The caller is the current task and pins its cancellation flag through
/// delivery. Other threads may only load the flag atomically.
pub unsafe fn foreign_cancel_flag(context: *const Context) -> *const AtomicBool {
    // SAFETY: the current task pins this context and its request flag.
    unsafe {
        if (*context).cancel_shield != 0 || (*context).finalizing != 0 {
            ptr::null()
        } else {
            cancel_flag(crate::tasks::current_task())
        }
    }
}

/// # Safety
/// Context belongs to this task; primary is available on a normal path.
#[inline(always)]
pub unsafe fn check_cancel(context: *mut Context, site: u64) -> u8 {
    // SAFETY: the operation pins the current task and its context.
    unsafe { check_cancel_for(context, site, crate::tasks::current_task()) }
}

/// # Safety
/// As for `check_cancel`, with the active task passed by the caller.
#[inline(always)]
pub(crate) unsafe fn check_cancel_for(context: *mut Context, site: u64, task: *mut Task) -> u8 {
    // SAFETY: the operation pins the running task and its context.
    if unsafe { cancel_pending_for(context, task) } {
        // SAFETY: this task exclusively owns the observed request and primary.
        unsafe { observe_cancel(context, site, task, true) };
        1
    } else {
        0
    }
}

/// Observes cancellation as a typed outcome rather than a failure cause.
/// # Safety
/// The context belongs to the running task.
pub unsafe fn check_abort(context: *mut Context, site: u64) -> bool {
    let task = crate::tasks::current_task();
    // SAFETY: the operation pins the running task and its context.
    unsafe {
        if !cancel_pending_for(context, task) {
            return false;
        }
        observe_cancel(context, site, task, false);
    }
    true
}

#[cold]
#[inline(never)]
unsafe fn observe_cancel(context: *mut Context, site: u64, task: *mut Task, raise: bool) {
    // SAFETY: the operation entry exclusively owns this task context.
    unsafe {
        before_commit();
        if task.is_null() {
            (*context).cancel_requested.store(false, Ordering::Release);
        } else {
            cancel_flag(task).store(false, Ordering::Release);
        }
        if raise {
            causes::record(&mut *context, Cause::new(cause::CANCELLED, site));
        }
        event(CANCELLED, 0, site);
    }
}
/// # Safety
/// Active context and available primary on a normal path. This is an explicit
/// checkpoint; production pure code never calls it implicitly.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_check_cancel(context: *mut Context, site: u64) -> u8 {
    // SAFETY: observe entry in its commit turn.
    unsafe {
        before_commit();
        if check_cancel(context, site) != 0 {
            return 1;
        }
        if (*context).events != 0 {
            event_in(context, CHECK_CANCEL, 0, 0);
        }
        0
    }
}
