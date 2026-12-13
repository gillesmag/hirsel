//! Task stack zones above the guard page: user allowance, cleanup margin released
//! on `Stack` refusal for finalizers, and engine reserve covering two max-size frames plus runtime calls.

pub const ALLOWANCE: u64 = 7680 << 10;
pub const MARGIN: u64 = 256 << 10;
pub const ENGINE_CALLS: u64 = 512 << 10;
pub const RESERVATION: u64 = 16 << 20;
pub const FRAME_CEILING: u64 = ALLOWANCE / 2;
pub const RESERVATION_FLOOR: u64 = ALLOWANCE + MARGIN + 2 * FRAME_CEILING + ENGINE_CALLS;

pub const fn admits_reservation(bytes: u64, page: u64) -> bool {
    page != 0 && bytes >= RESERVATION_FLOOR && bytes.is_multiple_of(page)
}

const _: () = assert!(RESERVATION >= RESERVATION_FLOOR);
