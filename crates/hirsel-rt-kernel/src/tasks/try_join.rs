//! `task.try_join` and the ended-child tail it shares with `join`.
#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unreachable
)]
use super::*;
use hirsel_core_layout::event::JOIN_RUNNING;

/// Join an ended child: move its result or chain out, record JOIN and retire it.
/// # Safety
/// `task` is `handle`'s ended task; the caller consumes the handle.
pub(super) unsafe fn joined(task: *mut Task, handle: *mut TaskHandle, result: *mut u8) -> Join {
    // SAFETY: by the contract; the ended child no longer touches its record.
    unsafe {
        let failed = (*task).failed != 0;
        let causes = std::mem::take(&mut (*(*task).running.context).causes);
        let cancelled = causes
            .iter()
            .next()
            .is_some_and(|cause| cause.kind() == cause::CANCELLED);
        if !failed {
            ptr::copy_nonoverlapping((*task).result, result, (*task).layout.result.bytes);
        }
        event(JOIN, (*task).running.id, u64::from(failed));
        retire(TaskHandle::mounted(handle));
        Join {
            kind: if cancelled { 2 } else { u8::from(failed) },
            causes: causes.into_raw(),
            status: 0,
        }
    }
}
#[repr(C)]
pub struct TryJoin {
    pub kind: u8,
    pub causes: *mut Cell,
}
impl TryJoin {
    /// The child `id` is still running: record the JOIN poll; the caller keeps the handle.
    pub(crate) fn running(id: u64) -> Self {
        event(JOIN, id, JOIN_RUNNING);
        Self {
            kind: JOIN_RUNNING as u8,
            causes: ptr::null_mut(),
        }
    }
}
/// `task.try_join`: never waits, never fails and is not a cancellation point.
/// An ended child is joined as `join` joins it; a running one records a JOIN
/// poll (`JOIN_RUNNING`, also the returned kind) and the handle stays the caller's.
/// # Safety
/// Live handle and writable R destination; the caller consumes the handle
/// unless the kind is `JOIN_RUNNING`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_try_join(
    context: *mut Context,
    handle: *mut TaskHandle,
    result: *mut u8,
) -> TryJoin {
    if crate::units_lang::is_helper(handle) {
        // SAFETY: as below, for a helper's handle.
        return unsafe { crate::units_lang::try_join(context, handle, result) };
    }
    // SAFETY: the parent owns the task; nothing here switches.
    unsafe {
        before_commit();
        let task = TaskHandle::mounted(handle);
        if (*task).state != State::Ended {
            return TryJoin::running((*task).running.id);
        }
        let joined = joined(task, handle, result);
        TryJoin {
            kind: joined.kind,
            causes: joined.causes,
        }
    }
}
