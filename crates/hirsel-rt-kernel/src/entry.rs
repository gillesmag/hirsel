use crate::provider::Provider;

/// Host metadata. Its index + 1 is the numeric provider handle. Source code
/// cannot construct or inspect this metadata; copying a handle copies designation.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Grant {
    pub kind: u8,
    pub provider: *const Provider,
    pub handle: u64,
    pub terminal: bool,
}
#[repr(C)]
pub struct Requirement {
    pub kind: u8,
    pub index: usize,
}
