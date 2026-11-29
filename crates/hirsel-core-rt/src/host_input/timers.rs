use std::time::Duration;

/// One sample retires the entire due prefix of the timer heap. Only the
/// resulting wakes reach a recorded scheduler, in readiness-then-timer order.
pub(crate) struct TimerSample(u64);

impl TimerSample {
    pub(crate) fn now() -> Self {
        #[cfg(test)]
        if let Some(at) = TIMER_SAMPLE.get() {
            return Self(at);
        }
        Self(crate::os::monotonic_ns())
    }

    pub(crate) fn includes(&self, deadline: u64) -> bool {
        deadline <= self.0
    }
}

#[cfg(test)]
thread_local! {
    static TIMER_SAMPLE: std::cell::Cell<Option<u64>> = const { std::cell::Cell::new(None) };
}

#[cfg(test)]
pub(crate) fn with_sample(at: u64, run: impl FnOnce()) {
    let previous = TIMER_SAMPLE.replace(Some(at));
    run();
    TIMER_SAMPLE.set(previous);
}

/// Physical time for waiting on a host wake or releasing idle resources.
/// A zero remainder denotes an already expired deadline.
pub(crate) struct HostDeadline(pub(crate) u64);

impl HostDeadline {
    pub(crate) fn remaining(self) -> Duration {
        Duration::from_nanos(self.0.saturating_sub(crate::os::monotonic_ns()))
    }

    pub(crate) fn expired(at: u64) -> bool {
        crate::os::monotonic_ns() >= at
    }

    pub(crate) fn poll_timeout(deadline: Option<u64>) -> i32 {
        deadline.map_or(-1, |at| {
            at.saturating_sub(crate::os::monotonic_ns())
                .div_ceil(1_000_000)
                .min(i32::MAX as u64) as i32
        })
    }
}
