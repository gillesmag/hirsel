use std::time::Duration;

/// Scheduler timestamps use the maximal deadline when the host clock refuses a sample.
#[inline(never)]
pub fn monotonic_ns() -> u64 {
    crate::host::clock::monotonic_ns().unwrap_or(u64::MAX)
}

/// One sample retires the entire due prefix of the timer heap. Only the
/// resulting wakes reach a recorded scheduler, in readiness-then-timer order.
pub struct TimerSample(u64);

impl TimerSample {
    pub fn now() -> Self {
        #[cfg(feature = "unit-check")]
        if let Some(at) = TIMER_SAMPLE.get() {
            return Self(at);
        }
        Self(monotonic_ns())
    }

    pub fn includes(&self, deadline: u64) -> bool {
        deadline <= self.0
    }
}

#[cfg(feature = "unit-check")]
thread_local! {
    static TIMER_SAMPLE: std::cell::Cell<Option<u64>> = const { std::cell::Cell::new(None) };
}

#[cfg(feature = "unit-check")]
pub fn with_sample(at: u64, run: impl FnOnce()) {
    let previous = TIMER_SAMPLE.replace(Some(at));
    run();
    TIMER_SAMPLE.set(previous);
}

/// Physical time for waiting on a host wake or releasing idle resources.
/// A zero remainder denotes an already expired deadline.
pub struct HostDeadline(pub u64);

impl HostDeadline {
    pub fn remaining(self) -> Duration {
        Duration::from_nanos(self.0.saturating_sub(monotonic_ns()))
    }

    pub fn expired(at: u64) -> bool {
        monotonic_ns() >= at
    }

    pub fn poll_timeout(deadline: Option<u64>) -> i32 {
        deadline.map_or(-1, |at| {
            at.saturating_sub(monotonic_ns())
                .div_ceil(1_000_000)
                .min(i32::MAX as u64) as i32
        })
    }
}
