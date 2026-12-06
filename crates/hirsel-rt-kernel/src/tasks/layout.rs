//! The shape of a task as its spawn site describes it.
#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unreachable
)]
use crate::{Context, code::ExecutionPin};

/// A generated body cleans every local owner, including task handles, before
/// returning. The runtime trusts that cleanup; it never scans for omitted drops.
pub type Body = unsafe extern "C" fn(*mut Context, *mut u8, *mut u8) -> u8;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct ValueLayout {
    pub bytes: usize,
    pub align: usize,
    pub logical: u64,
    /// The compiler's resumable cleanup of one value in place, run on the
    /// active drain (crate::counted::Recipe). None for a task input, which the child
    /// body always cleans itself.
    pub clean: Option<crate::counted::Recipe>,
}
#[repr(C)]
#[derive(Clone, Copy)]
pub struct TaskLayout {
    pub input: ValueLayout,
    pub result: ValueLayout,
}

impl TaskLayout {
    pub fn pin_recipes(&self, context: &Context, body: Body) -> Box<[ExecutionPin]> {
        [
            ExecutionPin::pin_pc(Some(context), body as usize),
            ExecutionPin::recipe(context, self.input.clean),
            ExecutionPin::recipe(context, self.result.clean),
        ]
        .into_iter()
        .flatten()
        .collect()
    }
}
