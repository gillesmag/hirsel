//! Darwin ABI constants not exported by `libc` (macOS 26.4 SDK; floor macOS 26.0).

pub const O_RESOLVE_BENEATH: i32 = 0x1000;

pub const POSIX_SPAWN_SETSID: i32 = 0x0400;
