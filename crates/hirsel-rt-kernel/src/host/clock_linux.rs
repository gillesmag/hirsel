//! Hirsel's clocks on Linux. The monotonic clock is `CLOCK_MONOTONIC`, which
//! stops while the machine sleeps; the boot clock is `CLOCK_BOOTTIME`, which
//! does not; the wall clock is `CLOCK_REALTIME`. All are vDSO reads that never
//! enter the kernel.
use std::io;

fn read(clock: libc::clockid_t) -> Option<libc::timespec> {
    let mut now = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: a valid writable timespec for a host clock.
    (unsafe { libc::clock_gettime(clock, &mut now) } == 0).then_some(now)
}

fn nanos(now: libc::timespec) -> io::Result<u64> {
    let overflow = || io::Error::from_raw_os_error(libc::EOVERFLOW);
    let seconds = u64::try_from(now.tv_sec).map_err(|_| overflow())?;
    let nanos = u64::try_from(now.tv_nsec).map_err(|_| overflow())?;
    seconds
        .checked_mul(1_000_000_000)
        .and_then(|value| value.checked_add(nanos))
        .ok_or_else(overflow)
}

/// Nanoseconds on the monotonic clock.
#[inline(always)]
pub fn monotonic_ns() -> io::Result<u64> {
    nanos(read(libc::CLOCK_MONOTONIC).ok_or_else(io::Error::last_os_error)?)
}

/// Nanoseconds on the suspend-inclusive boot clock.
#[inline(always)]
pub fn boot_ns() -> io::Result<u64> {
    nanos(read(libc::CLOCK_BOOTTIME).ok_or_else(io::Error::last_os_error)?)
}

/// Milliseconds since the Unix epoch on the wall clock.
#[inline(always)]
pub fn wall_ms() -> Option<u64> {
    let now = read(libc::CLOCK_REALTIME)?;
    u64::try_from(i128::from(now.tv_sec) * 1000 + i128::from(now.tv_nsec) / 1_000_000).ok()
}
