//! Typed runtime outcome channel (`HIRSEL_OUTCOME_FD`) shared across startup,
//! cause reporting, main error reporting, and async-signal-safe run stops.
#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unreachable
)]

pub use hirsel_observation_format::outcome::*;
use std::sync::atomic::{AtomicI32, Ordering};

static OUTCOME_FD: AtomicI32 = AtomicI32::new(-1);

/// Capture the inherited outcome descriptor named by `HIRSEL_OUTCOME_FD` once
/// for a standalone process and mark it `FD_CLOEXEC` so child processes cannot
/// overwrite this run's outcome record.
pub fn init_from_env() {
    if crate::run_stop::is_contained() || OUTCOME_FD.load(Ordering::Acquire) >= 0 {
        return;
    }
    let Some(value) = std::env::var_os(OUTCOME_FD_ENV) else {
        return;
    };
    let Some(text) = value.to_str() else {
        return;
    };
    if text.is_empty() || !text.bytes().all(|b| b.is_ascii_digit()) {
        return;
    }
    let Ok(fd) = text.parse::<i32>() else {
        return;
    };
    if fd < 3 {
        return;
    }
    // SAFETY: `fcntl` queries and updates descriptor flags without closing `fd`.
    unsafe {
        if libc::fcntl(fd, libc::F_GETFD) < 0 {
            return;
        }
        let _ = libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC);
    }
    let _ = OUTCOME_FD.compare_exchange(-1, fd, Ordering::AcqRel, Ordering::Acquire);
}

/// Write a `RunStop` record without allocating; safe inside a signal handler.
pub fn write_stop_signal_safe(name: &[u8]) {
    let fd = OUTCOME_FD.load(Ordering::Acquire);
    if fd < 0 {
        return;
    }
    let mut buf = [0u8; 256];
    let len = encode_stop_into(name, &mut buf);
    if len == 0 {
        return;
    }
    // SAFETY: `lseek` and `write` are async-signal-safe and `buf` lives through the call.
    unsafe {
        let _ = libc::lseek(fd, 0, libc::SEEK_SET);
        let _ = libc::write(fd, buf.as_ptr().cast(), len);
    }
}

/// Write a structured outcome record to the inherited outcome descriptor, if any.
pub fn write_record(record: &OutcomeRecord) {
    if crate::run_stop::is_contained() {
        return;
    }
    let fd = OUTCOME_FD.load(Ordering::Acquire);
    if fd < 0 {
        return;
    }
    let bytes = encode(record);
    // SAFETY: `lseek` resets the private outcome file before writing the final record.
    unsafe {
        let _ = libc::lseek(fd, 0, libc::SEEK_SET);
    }
    crate::process::diagnostic(fd, &bytes);
}
