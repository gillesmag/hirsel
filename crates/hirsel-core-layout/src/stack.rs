//! FAIL-17's stack numbers, shared by the front (the frame ceiling), the
//! evaluator and the native runtime (the task stack's limit word).
//!
//! A task stack is a 16 MiB reservation above one guard page. Pages become
//! writable when touched, so the reservation costs address space only. From
//! the top down:
//! - the **allowance**, 7.5 MiB: user code's activations, refused (`Stack`) at
//!   an entry whose stack pointer, its frame made, lies below it;
//! - the **cleanup margin**, 256 KiB: released by a `Stack` refusal so the
//!   finalizers cleanup runs after it can run, and taken back when an
//!   `isolate` catches the failure;
//! - the **engine reserve**, the rest: two frames of the largest size the
//!   ceiling admits, plus the runtime's own calls. A refused activation's frame
//!   is already made, and its cleanup drops its owned arguments, which can enter
//!   one finalizer beneath it. A finalizer borrows its receiver, so its own
//!   refused entry has nothing to drop and enters no further user code.

/// Bytes of a task stack user code may use (FAIL-17's stack allowance).
pub const ALLOWANCE: u64 = 7680 << 10;
/// Bytes below the allowance that finalizers may use after a `Stack` refusal.
/// 256 KiB is 64 activations of a 4 KiB frame: room for a finalizer and the
/// callees it makes, as HotSpot's reserved zone keeps room for critical code,
/// while a finalizer that recurses without bound is still refused.
pub const MARGIN: u64 = 256 << 10;
/// Bytes of the engine reserve kept for the runtime's own calls and generated glue.
pub const ENGINE_CALLS: u64 = 512 << 10;
/// The default virtual size of a task stack above its guard page
/// (`build.stack.reserve_bytes`).
pub const RESERVATION: u64 = 16 << 20;
/// The largest frame a function may have (FAIL-17's frame ceiling). The front
/// applies it to a body's slots and each native engine to the machine frame it
/// emits, so engine storage such as a task-input buffer is inside the bound.
pub const FRAME_CEILING: u64 = ALLOWANCE / 2;
/// The least reservation above the guard: the allowance, the margin, the refused
/// frame with the finalizer frame beneath it, and the engine's calls.
pub const RESERVATION_FLOOR: u64 = ALLOWANCE + MARGIN + 2 * FRAME_CEILING + ENGINE_CALLS;

/// Whether a reservation of `bytes` maps whole pages and covers [`RESERVATION_FLOOR`].
pub const fn admits_reservation(bytes: u64, page: u64) -> bool {
    page != 0 && bytes >= RESERVATION_FLOOR && bytes.is_multiple_of(page)
}

const _: () = assert!(RESERVATION >= RESERVATION_FLOOR);
