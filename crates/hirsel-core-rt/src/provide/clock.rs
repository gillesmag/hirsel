use super::*;

#[cfg(all(test, feature = "record"))]
pub(crate) unsafe fn next_call_id(context: *mut Context, served: u64) -> u64 {
    // SAFETY: the deadline fixture borrows a live Served word.
    let provider = unsafe { files(context) }.registry.file_provider(served);
    let Cell::Port(port) = (unsafe { cell(provider.state) }) else {
        unreachable!("a Served word names a port")
    };
    lock(port).next_id
}
use hirsel_rt_kernel::tasks::channel_clock::{self, ChannelClock};

/// Remove the timer a completed I/O operation registered under its token.
/// # Safety
/// The provider is live and belongs to a Clock capability.
pub(crate) unsafe fn retire_deadline(provider: &Provider, token: u64) {
    if owns(provider) {
        // SAFETY: the provided Clock pins its cell.
        let Cell::Clock(clock) = (unsafe { cell(provider.state) }) else {
            unreachable!("a Clock designates a clock cell");
        };
        lock(clock).timers.retain(|&(_, _, t)| t != token);
    }
}

pub(super) fn deadline(request: &Request) -> u64 {
    if request.buffer.len < 8 {
        return 0;
    }
    // SAFETY: SLEEP_UNTIL carries its eight-byte deadline in the buffer.
    unsafe { request.buffer.data.cast::<u64>().read_unaligned() }
}

/// The clock and deadline from the served call's adapter (NOTES 35).
/// # Safety
/// `request` is a pinned call on a port of this vocabulary.
pub(super) unsafe fn call_until(vocab: Vocab, request: &Request) -> Option<(Provider, u64, u64)> {
    // SAFETY: the adapters pin the request type selected by the operation.
    unsafe {
        match (vocab, request.operation) {
            (Vocab::Exec, EXEC_WAIT) => (*request.path.cast::<Call<ProcCall>>()).data.until,
            (Vocab::Net, op) if unix_operation(op) => (*request.path.cast::<UnixRequest>()).until,
            (Vocab::Net, op) if udp_operation(op) => crate::udp_net::served::until(request),
            (Vocab::Net, _) | (Vocab::Exec, RECV_BOUNDED | SEND_PAIR) => {
                (*request.path.cast::<crate::net::NetworkRequest>()).until
            }
            _ => None,
        }
    }
}

#[derive(Default)]
pub(super) struct ClockCell {
    pub(super) mono: u64,
    pub(super) boot: u64,
    pub(super) wall: u64,
    /// Waits on this clock's deadlines in registration order: a token stays
    /// until its deadline is reached; a stale one is pruned at quiescence.
    pub(super) timers: Vec<(u64, u64, u64)>,
    pub(super) channel_timers: channel_clock::Arms,
    pub(super) registration: u64,
    /// Waits on this clock's wall time, as `timers`; `set_wall` readies them.
    pub(super) wall_timers: Vec<(u64, u64)>,
    /// `clock.idle` waits: the token and whether quiescence has woken it.
    pub(super) idle: Vec<(u64, bool)>,
}

impl ClockCell {
    pub(super) fn try_next_registration(
        &mut self,
    ) -> Result<u64, hirsel_rt_kernel::run_stop::Stop> {
        self.registration = self
            .registration
            .checked_add(1)
            .ok_or_else(|| hirsel_rt_kernel::run_stop::Stop::from_static(b"TimerArms"))?;
        Ok(self.registration)
    }

    pub(super) fn next_registration(&mut self) -> u64 {
        self.try_next_registration()
            .unwrap_or_else(|stop| hirsel_rt_kernel::run_stop::raise(stop))
    }

    pub(super) fn next_deadline(&self) -> Option<u64> {
        self.timers
            .iter()
            .map(|&(at, _, _)| at)
            .chain(self.channel_timers.first().map(|(at, _)| at))
            .min()
    }
}

/// The cell of a provided clock.
fn clock_cell(clock: ChannelClock) -> *const Mutex<ClockCell> {
    clock.0.cast()
}

/// # Safety
/// The provider is live and belongs to a Clock capability.
#[unsafe(export_name = "hirsel_rt_channel_clock_of")]
unsafe fn channel_clock_of(provider: &Provider, handle: u64) -> Option<ChannelClock> {
    if !owns(provider) {
        return None;
    }
    // SAFETY: a provided Clock pins the cell through its run.
    match unsafe { cell(provider.state) } {
        Cell::Clock(clock) => Some(ChannelClock(
            (clock as *const Mutex<ClockCell>).cast(),
            provider.state,
            handle,
        )),
        _ => unreachable!("a Clock designates a clock cell"),
    }
}

/// # Safety
/// The waiting task owns this arm and the run pins this clock.
#[unsafe(export_name = "hirsel_rt_channel_clock_arm")]
unsafe fn channel_clock_arm(
    this: ChannelClock,
    arm: channel_clock::Link,
    at: u64,
    observed: bool,
) -> bool {
    // SAFETY: this task pins the clock and its own timer slot.
    unsafe {
        let mut clock = lock(&*clock_cell(this));
        // A deadline on a withdrawn clock (MEM-24) has passed.
        if at <= clock.mono || !live(this.1, this.2) {
            if observed {
                // The recorded observation was before this expiry.
                // Arrange a wake, then make the next poll observe it.
                let sequence = match clock.try_next_registration() {
                    Ok(seq) => seq,
                    Err(stop) => {
                        drop(clock);
                        hirsel_rt_kernel::run_stop::raise(stop);
                    }
                };
                clock.channel_timers.insert(arm, sequence);
                clock.channel_timers.fire_first();
            }
            return observed;
        }
        let sequence = match clock.try_next_registration() {
            Ok(seq) => seq,
            Err(stop) => {
                drop(clock);
                hirsel_rt_kernel::run_stop::raise(stop);
            }
        };
        clock.channel_timers.insert(arm, sequence);
        true
    }
}

/// # Safety
/// The running task still owns the arm and pins this clock.
#[unsafe(export_name = "hirsel_rt_channel_clock_retire")]
unsafe fn channel_clock_retire(this: ChannelClock, arm: channel_clock::Link) {
    // SAFETY: the clock lock serializes retirement with expiry.
    unsafe { lock(&*clock_cell(this)).channel_timers.retire(arm) }
}

/// The earliest arm registered on a provided clock.
#[cfg(test)]
pub(crate) fn first_channel_arm(clock: ChannelClock) -> Option<(u64, u64)> {
    // SAFETY: tests inspect the clock before ending the run.
    unsafe { lock(&*clock_cell(clock)).channel_timers.first() }
}

/// `clock.advance_to(mut h, mono_ns)`: time never moves back. Every wait whose
/// deadline is now reached is readied, earliest deadline first, ties in
/// registration order.
/// # Safety
/// Context is running and `hand` is a live ClockHand.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_clock_advance_to(
    context: *mut Context,
    hand: u64,
    mono: u64,
    site: u64,
) -> Outcome {
    // SAFETY: forwarded.
    unsafe { advance(context, hand, mono, None, site) }
}

/// Advances both elapsed readings before readying any monotonic timer.
/// # Safety
/// Context is running and `hand` is a live ClockHand.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_clock_advance_to_with_boot(
    context: *mut Context,
    hand: u64,
    mono: u64,
    boot: u64,
    site: u64,
) -> Outcome {
    // SAFETY: forwarded.
    unsafe { advance(context, hand, mono, Some(boot), site) }
}

unsafe fn advance(
    context: *mut Context,
    hand: u64,
    mono: u64,
    boot: Option<u64>,
    site: u64,
) -> Outcome {
    // SAFETY: forwarded.
    let Some((Cell::Clock(clock), state, handle)) = (unsafe { held(context, hand) }) else {
        // SAFETY: forwarded; a forgotten hand's cell was withdrawn.
        return unsafe { withdrawn(context, site) };
    };
    let mut due = Vec::new();
    let mut clock = lock(clock);
    if !live(state, handle) {
        drop(clock);
        // SAFETY: forwarded.
        return unsafe { withdrawn(context, site) };
    }
    let before = clock.mono;
    clock.mono = clock.mono.max(mono);
    clock.boot = match boot {
        Some(boot) => clock.boot.max(boot).max(clock.mono),
        None => clock.boot.saturating_add(clock.mono - before),
    };
    let now = clock.mono;
    clock.timers.retain(|&(at, sequence, token)| {
        if at <= now {
            due.push((at, sequence, token));
            false
        } else {
            true
        }
    });
    due.sort_unstable();
    for (at, sequence, token) in due {
        while clock
            .channel_timers
            .first()
            .is_some_and(|arm| arm < (at, sequence))
        {
            // SAFETY: the clock mutex pins the nonempty arm list until publication.
            unsafe { clock.channel_timers.fire_first() };
        }
        hirsel_rt_kernel::readiness::hirsel_core_ready(token);
    }
    while clock
        .channel_timers
        .first()
        .is_some_and(|(at, _)| at <= now)
    {
        // SAFETY: the clock mutex pins the nonempty arm list until publication.
        unsafe { clock.channel_timers.fire_first() };
    }
    Outcome::default()
}

/// `clock.set_wall(mut h, wall_ms)`: the wall clock may move either way. Every
/// wall wait now reached is readied, earliest reading first, ties in
/// registration order.
/// # Safety
/// Context is running and `hand` is a live ClockHand.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_clock_set_wall(
    context: *mut Context,
    hand: u64,
    wall: u64,
    site: u64,
) -> Outcome {
    // SAFETY: forwarded.
    let Some((Cell::Clock(clock), state, handle)) = (unsafe { held(context, hand) }) else {
        // SAFETY: forwarded; a forgotten hand's cell was withdrawn.
        return unsafe { withdrawn(context, site) };
    };
    let mut due = Vec::new();
    {
        let mut clock = lock(clock);
        if !live(state, handle) {
            drop(clock);
            // SAFETY: forwarded.
            return unsafe { withdrawn(context, site) };
        }
        clock.wall = wall;
        clock.wall_timers.retain(|&(at, token)| {
            let reached = at <= wall;
            if reached {
                due.push((at, token));
            }
            !reached
        });
    }
    due.sort_by_key(|&(at, _)| at);
    for (_, token) in due {
        hirsel_rt_kernel::readiness::hirsel_core_ready(token);
    }
    Outcome::default()
}

/// Wait for a queued call's answer until its deadline, or time it out.
/// # Safety
/// `request` is the caller's pinned request on this port.
pub(super) unsafe fn await_call(
    port: &Mutex<Port>,
    request: &Request,
    token: u64,
    resume: bool,
) -> Step {
    // SAFETY: this call pins its adapter and clock.
    let until = unsafe { call_until(lock(port).vocab, request) };
    let due = unsafe {
        crate::host_input::DeadlineSite::Served {
            operation: request.operation,
            resume,
        }
        .query(until, token)
    };
    match due {
        crate::host_input::Due::Passed => {
            unsafe { collect(port, request, token, Some(timed_out(request.operation))) }
                .map_or_else(pending, done)
        }
        due => Step {
            kind: STEP_PENDING,
            deadline_ns: due.host().unwrap_or(0),
            ..Step::default()
        },
    }
}
