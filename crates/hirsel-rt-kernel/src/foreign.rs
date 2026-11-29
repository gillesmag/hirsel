//! Foreign-call descriptors pinned by a native execution.
use hirsel_core_layout::abi_layout;
pub mod contained;
pub type Thunk = unsafe extern "C" fn(*mut u64) -> u64;

/// A nominal kind owns its release thunk. Each linked image has one
/// descriptor per (interface, kind).
#[repr(C)]
pub struct Kind {
    pub release: Thunk,
    pub waits: bool,
    /// A contained kind's release call (FFI-12). Its `release` thunk is
    /// never entered, and the run's end releases none of its handles.
    pub contained: *const contained::Call,
}

// SAFETY: a kind is an immutable link-time descriptor, and its contained
// call descriptor is too.
unsafe impl Sync for Kind {}

impl Kind {
    pub fn is_contained(&self) -> bool {
        !self.contained.is_null()
    }
}

/// A slot in the checked foreign signature. A Dir is independent of handle kinds.
#[repr(C)]
pub struct Parameter {
    pub kind: *const Kind,
    pub dir: bool,
}

const _: () = {
    assert!(std::mem::size_of::<Parameter>() == abi_layout::FOREIGN_PARAMETER_BYTES);
    assert!(std::mem::offset_of!(Parameter, dir) == abi_layout::FOREIGN_PARAMETER_DIR);
};

/// The helper protocol uses the scheduler's parking adapter privately.
pub const WAIT_OP: u8 = u8::MAX;
pub const RELEASE_WAIT_OP: u8 = u8::MAX - 1;
