//! A task's arm on a virtual clock lives in its own timer slot.
use super::{Task, Timer};
use hirsel_rt_kernel::readiness::arms::CHANNEL_TOKEN_TAG;
use hirsel_rt_kernel::tasks::channel_clock::{Arm, Link};

const _: () = {
    assert!(size_of::<Arm>() == size_of::<Timer<Task>>());
    assert!(align_of::<Arm>() == align_of::<Timer<Task>>());
};

/// # Safety
/// The running task owns its timer slot, which is outside every list.
pub(super) unsafe fn initialize(task: *mut Task, at: u64) -> Link {
    // SAFETY: the task pins its timer slot and scheduler.
    unsafe {
        let arm = (*task).timer.get().cast::<Arm>();
        let token = super::operation_token() | CHANNEL_TOKEN_TAG;
        arm.write(Arm::new(
            at,
            token,
            std::sync::Arc::as_ptr(&(*(*task).run).readies),
        ));
        arm
    }
}

/// # Safety
/// The scheduler owns the task, which is waiting on an armed virtual clock.
pub(super) unsafe fn token(task: *mut Task) -> u64 {
    // SAFETY: the token is immutable throughout registration.
    unsafe { (*(*task).timer.get().cast::<Arm>()).token() }
}

/// # Safety
/// The task has removed this arm from the clock and the ready inbox.
pub(super) unsafe fn reset(task: *mut Task) {
    // SAFETY: only the task can reach the timer storage again.
    unsafe { (*task).timer.get().write(Timer::default()) }
}
