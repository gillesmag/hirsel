//! Park a unit until its host operation publishes a completion.
use super::{UnitKey, in_unit, park_unit, pool, pool_hooks, untied, wake_unit, worker_ix};
use std::{
    ptr,
    sync::atomic::{AtomicBool, Ordering},
};

pub(super) fn current_file_poller() -> Option<std::sync::Arc<hirsel_rt_reactor::Poller>> {
    (in_unit() && pool().pollers.choice().reactor().completes_files())
        .then(|| pool().slots[worker_ix()].poller.clone())
}

pub fn file_poller() -> Option<std::sync::Arc<hirsel_rt_reactor::Poller>> {
    if untied() {
        (pool_hooks().file_poller)()
    } else {
        None
    }
}

pub fn uses_file_ring() -> bool {
    super::file_poller().is_some()
}

/// Submit on this slot and park until its CQE, with the request still pinned.
///
/// # Safety
/// A ring unit is running. Every operand named by the SQE lives through
/// completion, and the entry generates exactly one CQE.
pub(super) unsafe fn file_request_pool(
    entry: hirsel_rt_reactor::FileEntry,
) -> std::io::Result<i32> {
    use std::sync::atomic::AtomicI32;

    struct FileReply {
        result: AtomicI32,
        reply: Reply,
    }

    unsafe fn complete(context: *const (), result: i32) {
        // SAFETY: the unit's stack retains the cell until `Reply::wait` returns.
        let file = context.cast::<FileReply>();
        unsafe {
            (*file).result.store(result, Ordering::Relaxed);
            Reply::complete(&raw const (*file).reply);
        }
    }

    let answer = FileReply {
        result: AtomicI32::new(0),
        reply: Reply::new(),
    };
    let p = pool();
    p.net_used.store(true, Ordering::Relaxed);
    // SAFETY: `cur` is the running unit. It cannot leave the slot before
    // queuing the entry or leave this frame before its one completion.
    let request = hirsel_rt_reactor::FileRequest::new(entry, (&raw const answer).cast(), complete);
    assert!(unsafe { p.slots[worker_ix()].poller.submit_file(&raw const request) });
    answer.reply.wait();
    let result = answer.result.load(Ordering::Relaxed);
    if result < 0 {
        Err(std::io::Error::from_raw_os_error(-result))
    } else {
        Ok(result)
    }
}

/// Submit through the pool's file ring. Callers use this only after
/// `uses_file_ring`; keeping the pool implementation behind the hook lets
/// executables without units dead-strip the pool.
///
/// # Safety
/// Same contract as the pool file request.
pub unsafe fn file_request(entry: hirsel_rt_reactor::FileEntry) -> std::io::Result<i32> {
    // SAFETY: the caller establishes the pool file-ring contract.
    unsafe { (pool_hooks().file_request)(entry) }
}

/// A completion a unit parks on while another thread works for it.
pub struct Reply {
    done: AtomicBool,
    unit: UnitKey,
}

impl Reply {
    /// For the running unit, which must be inside the pool.
    pub fn new() -> Self {
        Self {
            done: AtomicBool::new(false),
            unit: crate::unit::current_key(),
        }
    }

    /// Publish completion and wake the waiting unit. The caller does not
    /// touch the reply afterwards: the unit can resume and free it at once.
    /// # Safety
    /// `this` is a live reply that has not completed.
    pub unsafe fn complete(this: *const Reply) {
        // SAFETY: by the contract; the record outlives the reply.
        unsafe {
            let key = (*this).unit;
            (*this).done.store(true, Ordering::Release);
            wake_unit(key);
        }
    }

    pub(super) fn is_done(&self) -> bool {
        self.done.load(Ordering::Acquire)
    }

    /// Park the running unit until `complete`. Any other wake of the unit
    /// (an arrival) parks it again: its tasks resume only after the call.
    /// The task's thread-locals and binding are put aside across the park, as
    /// at any other park, and restored on whichever thread resumed the unit.
    pub fn wait(&self) {
        self.wait_with(|| {});
    }

    /// Check for cancellation on the waiting Unit before every park.
    pub(super) fn wait_with(&self, mut before_park: impl FnMut()) -> bool {
        use crate::tasks::CALLBACK_TASK;
        if self.is_done() {
            return false;
        }
        let mut parked = false;
        let task = crate::tasks::current_task();
        // SAFETY: active and callback task descriptors are pinned by the waiting Unit.
        unsafe {
            crate::code::promote_worker_borrows(task);
            if CALLBACK_TASK.get() != task {
                crate::code::promote_worker_borrows(CALLBACK_TASK.get());
            }
        }
        crate::tasks::running::unbind();
        let callback = CALLBACK_TASK.replace(ptr::null_mut());
        // Keep any active fiber guard armed through `park_unit`: `run_unit`
        // captures and clears it on the worker's host stack after `switch_out`,
        // and restores it on the resuming worker's host stack before `switch_in`.
        // SAFETY: the parked owner retains its funding handle until this wait returns.
        unsafe {
            crate::funding::preserve_binding(|| {
                while {
                    before_park();
                    !self.is_done()
                } {
                    parked = true;
                    park_unit(None);
                }
            })
        };
        CALLBACK_TASK.set(callback);
        unsafe { crate::tasks::running::bind(task.cast()) };
        parked
    }
}
