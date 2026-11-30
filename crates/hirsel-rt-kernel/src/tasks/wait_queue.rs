//! Guest task handles and wait queues keep the directory's generation across mounts.
use std::num::NonZeroU32;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TaskKey {
    pub slot: u32,
    pub generation: NonZeroU32,
}

impl TaskKey {
    pub const ROOT: Self = Self {
        slot: 0,
        generation: NonZeroU32::MIN,
    };
}

#[derive(Default)]
pub struct WaitQueue {
    pub directory: *const (),
    pub last: Option<TaskKey>,
}
