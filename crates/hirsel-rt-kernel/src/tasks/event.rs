//! The scheduler event record and the provider that receives it.
#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unreachable
)]

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Event {
    pub kind: u8,
    pub task: u64,
    pub object: u64,
    pub value: u64,
}
/// Event callbacks record completed transitions and must not suspend/re-enter.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct SchedulerProvider {
    pub state: *mut u8,
    pub event: Option<unsafe extern "C" fn(*mut u8, Event)>,
    /// Reserved ABI word. Schedule scripts are installed by the Rust test harness.
    pub reserved: usize,
}
impl Default for SchedulerProvider {
    fn default() -> Self {
        Self {
            state: std::ptr::null_mut(),
            event: None,
            reserved: 0,
        }
    }
}
