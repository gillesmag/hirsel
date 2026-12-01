use crate::limit::Capacity;
use hirsel_core_layout::abi_layout;

pub const OVERFLOW: u8 = 0;
pub const BOUNDS: u8 = 1;
pub const DIVISION: u8 = 2;
pub const UNWRAP: u8 = 3;
pub const FAIL: u8 = 4;
pub const CANCELLED: u8 = 5;
pub const CAPACITY: u8 = 6;
pub const OUT_OF_TIME: u8 = 7;
/// FAIL-17: an activation of user code the stack allowance refused.
pub const STACK: u8 = 8;

/// Core's 32-byte Cause: `Fail`'s String at 0, then the site at 24. `CauseKind` is
/// that String's niche (FORM #75): every other kind is a capacity at or above 2^63
/// ([`hirsel_core_layout::abi_layout::cause_kind_word`]), so the chain owns a message buffer
/// exactly when the capacity is nonzero and below 2^63.
#[derive(Default)]
#[repr(C)]
pub struct Cause {
    pub message: StringMessage,
    pub site: u64,
}
impl Cause {
    /// A cause of `kind`, which is not [`FAIL`] (a failure has a message).
    pub fn new(kind: u8, site: u64) -> Self {
        assert!(
            kind != FAIL,
            "assertion `left != right` failed: a Fail cause carries its message"
        );
        Self {
            message: StringMessage {
                capacity: abi_layout::cause_kind_word(kind),
                ..Default::default()
            },
            site,
        }
    }
    pub fn fail(message: StringMessage, site: u64) -> Self {
        Self { message, site }
    }
    /// `Capacity(c)` (MEM-21): `c`'s words where `Fail`'s carrier has data and length.
    pub fn capacity(capacity: Capacity, site: u64) -> Self {
        Self {
            message: StringMessage {
                data: capacity.requested as *mut u8,
                len: capacity.available,
                capacity: abi_layout::cause_kind_word(CAPACITY),
            },
            site,
        }
    }
    pub fn kind(&self) -> u8 {
        abi_layout::cause_kind(self.message.capacity)
    }
    /// `Fail`'s message.
    pub fn message(&self) -> Option<&StringMessage> {
        (self.kind() == FAIL).then_some(&self.message)
    }
    /// A failed `assert(l OP r)` (PROG-3): its message is [`ASSERT`], and its cell
    /// holds the operand detail out of band.
    pub fn is_assert(&self) -> bool {
        self.kind() == FAIL && std::ptr::eq(self.message.data.cast_const(), ASSERT.as_ptr())
    }
}

/// The message of every recorded `assert` failure; `Cause::is_assert` tells it by address.
pub static ASSERT: [u8; 6] = *b"assert";

/// An owned String carrier retained in a prepaid cause cell. The buffer keeps
/// its original payer until the delivered chain is consumed.
#[derive(Default)]
#[repr(C)]
pub struct StringMessage {
    pub data: *mut u8,
    pub len: u64,
    pub capacity: u64,
}
