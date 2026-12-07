//! Darwin ABI constants the libc crate does not export, defined once for the
//! runtime crates (hirsel-test-platform's confined-open probe, which stays
//! libc-only, states `O_RESOLVE_BENEATH` itself).
//! Values from the macOS 26.4 SDK; the shipped floor is macOS 26.0
//! (`hirsel-core-layout` `apple_records.rs`).

/// `openat` flag: resolve every component beneath the starting directory
/// (macOS 26.4 SDK `sys/fcntl.h:128`).
pub const O_RESOLVE_BENEATH: i32 = 0x1000;

/// `posix_spawnattr_setflags` flag: the child starts a new session
/// (macOS 26.4 SDK `sys/spawn.h:61`).
pub const POSIX_SPAWN_SETSID: i32 = 0x0400;
