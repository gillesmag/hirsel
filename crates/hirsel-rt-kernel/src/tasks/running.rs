use std::ptr;

/// Scheduler state read by the native Arc fast path and by a running task's
/// funding account. This is the first field of the pinned task descriptor.
#[repr(C)]
pub struct RunningTask {
    pub arc_runtime: bool,
    pub arc_hooks: bool,
    #[cfg(feature = "record")]
    pub replay: bool,
    #[cfg(feature = "record")]
    pub latest_pair: bool,
    pub polls_left: u32,
    pub id: u64,
    #[cfg(feature = "record")]
    pub group: Option<crate::recording::group::Group>,
    pub context: *mut crate::Context,
}

impl RunningTask {
    pub fn new(id: u64, polls_left: u32) -> Self {
        Self {
            arc_runtime: false,
            arc_hooks: true,
            polls_left,
            id,
            #[cfg(feature = "record")]
            replay: false,
            #[cfg(feature = "record")]
            latest_pair: false,
            #[cfg(feature = "record")]
            group: None,
            context: ptr::null_mut(),
        }
    }
}

crate::moved_tls! { static CURRENT: *mut RunningTask = ptr::null_mut(); }

#[inline(always)]
pub fn current() -> *mut RunningTask {
    CURRENT.get()
}

#[inline(always)]
pub fn current_here() -> *mut RunningTask {
    CURRENT.get_here()
}

/// # Safety
/// A non-null task is pinned and exclusively executing on this worker
/// until the scheduler replaces or clears the binding, including on stop.
#[inline(always)]
pub unsafe fn bind(task: *mut RunningTask) {
    CURRENT.set(task);
}

/// # Safety
/// As for bind. No stack switch may occur during this worker-local access.
#[inline(always)]
pub unsafe fn bind_here(task: *mut RunningTask) {
    CURRENT.set_here(task);
}

pub fn unbind() -> *mut RunningTask {
    CURRENT.replace(ptr::null_mut())
}

pub fn current_id() -> u64 {
    let task = current();
    if task.is_null() {
        return 0;
    }
    // SAFETY: the executing worker pins the descriptor until the next switch.
    unsafe { (*task).id }
}

#[cfg(feature = "record")]
pub fn current_group() -> Option<crate::recording::group::Group> {
    let task = current();
    if task.is_null() {
        return None;
    }
    // SAFETY: the executing worker pins the descriptor through this read.
    unsafe { (*task).group }
}
