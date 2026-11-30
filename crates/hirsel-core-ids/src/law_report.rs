//! The native worker and its test runner append to the same law board report.
use std::fs::File;
use std::io::{self, Write};

/// Set by the law board on the compiler request, then replaced by the worker
/// variables below when the runner launches a native test.
pub const OUTPUT_ENV: &str = "HIRSEL_LAW_REPORT";
pub const WORKER_OUTPUT_ENV: &str = "HIRSEL_LAW_WORKER_REPORT";
pub const WORKER_START_ENV: &str = "HIRSEL_LAW_WORKER_START_NS";

/// Both processes use the same host clock so overlapping intervals agree.
pub fn now() -> u64 {
    let mut time = std::mem::MaybeUninit::<libc::timespec>::uninit();
    // SAFETY: clock_gettime initializes the output when it returns success.
    let status = unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, time.as_mut_ptr()) };
    assert_eq!(
        status,
        0,
        "read monotonic clock: {}",
        io::Error::last_os_error()
    );
    let time = unsafe { time.assume_init() };
    time.tv_sec as u64 * 1_000_000_000 + time.tv_nsec as u64
}

/// Write a complete line with one append so parallel native workers do not
/// interleave their records. Completed records need no process-exit flush.
pub fn phase(
    mut output: &File,
    phase: &'static str,
    start_ns: u64,
    end_ns: u64,
    store: Option<&str>,
) -> io::Result<()> {
    let pid = std::process::id();
    let mut line =
        format!("{{\"phase\":{phase:?},\"start_ns\":{start_ns},\"end_ns\":{end_ns},\"pid\":{pid}");
    if let Some(store) = store {
        line.push_str(",\"store\":");
        line.push_str(store);
    }
    line.push_str("}\n");
    loop {
        match output.write(line.as_bytes()) {
            Ok(written) if written == line.len() => return Ok(()),
            Ok(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::WriteZero,
                    "short law report append",
                ));
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        }
    }
}
