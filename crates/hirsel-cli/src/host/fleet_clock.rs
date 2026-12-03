//! Conservative UTC from the host's synchronized kernel clock. The controller signs a
//! sampled lower bound only when consecutive observations also agree on elapsed time.
use std::time::Instant;

#[derive(Clone, Copy)]
struct Observation {
    lower: u64,
    upper: u64,
}

impl Observation {
    fn new(seconds: i64, nanos: i64, max_error_us: i64) -> Option<Self> {
        // NTP's unsynchronized maximum dispersion is 16 seconds. Round the
        // error outward and the lower endpoint down to whole milliseconds.
        if !(0..1_000_000_000).contains(&nanos) || !(0..16_000_000).contains(&max_error_us) {
            return None;
        }
        let utc = u64::try_from(seconds)
            .ok()?
            .checked_mul(1000)?
            .checked_add(nanos as u64 / 1_000_000)?;
        let error = (max_error_us as u64).div_ceil(1000);
        Some(Self {
            lower: utc.checked_sub(error)?,
            upper: utc.checked_add(error + 1)?,
        })
    }
}

#[cfg(target_os = "linux")]
fn observe() -> Option<Observation> {
    // SAFETY: zero modes request a read. adjtimex initializes the clock state,
    // error bound and time as one observation.
    let mut ntp: libc::timex = unsafe { std::mem::zeroed() };
    if unsafe { libc::adjtimex(&mut ntp) } != libc::TIME_OK
        || ntp.status & (libc::STA_UNSYNC | libc::STA_CLOCKERR) != 0
    {
        return None;
    }
    let unit = if ntp.status & libc::STA_NANO != 0 {
        1
    } else {
        1000
    };
    Observation::new(
        ntp.time.tv_sec,
        ntp.time.tv_usec.checked_mul(unit)?,
        ntp.maxerror,
    )
}

#[cfg(target_os = "macos")]
fn observe() -> Option<Observation> {
    // SAFETY: ntp_gettime initializes this output on success.
    let mut ntp: libc::ntptimeval = unsafe { std::mem::zeroed() };
    if unsafe { libc::ntp_gettime(&mut ntp) } != 0 || ntp.time_state != 0 {
        return None;
    }
    Observation::new(ntp.time.tv_sec, ntp.time.tv_nsec, ntp.maxerror)
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn observe() -> Option<Observation> {
    None
}

pub(crate) struct ClockBound {
    prior: Option<(Instant, Instant, Observation)>,
}

impl ClockBound {
    pub(crate) fn new() -> Self {
        let mut clock = Self { prior: None };
        clock.read();
        clock
    }

    pub(crate) fn read(&mut self) -> Option<u64> {
        let start = Instant::now();
        let sample = observe()?;
        self.accept(start, Instant::now(), sample)
    }

    fn accept(&mut self, start: Instant, end: Instant, sample: Observation) -> Option<u64> {
        if let Some((before, after, prior)) = self.prior {
            let min = u64::try_from(start.checked_duration_since(after)?.as_millis()).ok()?;
            let max = u64::try_from(end.checked_duration_since(before)?.as_millis()).ok()?;
            // Two clocks each allowed 500 ppm can disagree by 1 ms per second.
            // Account for rounding at both ends of a monotonic measurement.
            let tolerance = max.div_ceil(1000) + 2;
            if sample.lower > prior.upper.checked_add(max)?.checked_add(tolerance)?
                || sample.upper < prior.lower.checked_add(min)?.saturating_sub(tolerance)
            {
                return None;
            }
        }
        self.prior = Some((start, end, sample));
        Some(sample.lower)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn lower_bound_holds_on_a_forward_jump() {
        let start = Instant::now();
        let mut clock = ClockBound { prior: None };
        let observed = |sec| Observation::new(sec, 999_999, 1001).unwrap();
        assert_eq!(clock.accept(start, start, observed(100)), Some(99_998));
        let next = start + Duration::from_secs(2);
        assert!(clock.accept(next, next, observed(86_400)).is_none());
        assert_eq!(clock.accept(next, next, observed(102)), Some(101_998));
        assert!(Observation::new(102, 0, -1).is_none());
        assert!(Observation::new(102, 0, 16_000_000).is_none());
    }
}
