//! Hirsel's clocks on Linux. The monotonic clock is `CLOCK_MONOTONIC`, which
//! stops while the machine sleeps; the boot clock is `CLOCK_BOOTTIME`, which
//! does not; the wall clock is `CLOCK_REALTIME`. All are vDSO reads that never
//! enter the kernel.
fn read(clock: libc::clockid_t) -> Option<libc::timespec> {
    let mut now = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: a valid writable timespec for a host clock.
    (unsafe { libc::clock_gettime(clock, &mut now) } == 0).then_some(now)
}

fn nanos(now: libc::timespec) -> Option<u64> {
    let seconds = u64::try_from(now.tv_sec).ok()?;
    let nanos = u64::try_from(now.tv_nsec).ok()?;
    seconds
        .checked_mul(1_000_000_000)
        .and_then(|value| value.checked_add(nanos))
}

/// Nanoseconds on the monotonic clock.
#[inline(always)]
pub fn monotonic_ns() -> Option<u64> {
    nanos(read(libc::CLOCK_MONOTONIC)?)
}

/// Nanoseconds on the suspend-inclusive boot clock.
#[inline(always)]
pub fn boot_ns() -> Option<u64> {
    nanos(read(libc::CLOCK_BOOTTIME)?)
}

/// Milliseconds since the Unix epoch on the wall clock.
#[inline(always)]
pub fn wall_ms() -> Option<u64> {
    let now = read(libc::CLOCK_REALTIME)?;
    u64::try_from(i128::from(now.tv_sec) * 1000 + i128::from(now.tv_nsec) / 1_000_000).ok()
}
