use super::*;

#[cfg(all(test, feature = "record"))]
pub(crate) unsafe fn next_call_id(context: *mut Context, served: u64) -> u64 {
    // SAFETY: the deadline fixture borrows a live Served word.
    let (provider, _) = unsafe { files(context) }.registry.resolve(served);
    let Cell::Port(port) = (unsafe { cell(provider.state) }) else {
        unreachable!("a Served word names a port")
    };
    lock(port).next_id
}
use hirsel_rt_kernel::tasks::channel_clock::{self, ChannelClock};

/// Remove the timer a completed I/O operation registered under its token.
/// # Safety
/// The provider is live and belongs to a Clock capability.
#[unsafe(export_name = "hirsel_rt_provider_retire_deadline")]
#[expect(clippy::unreachable, reason = "a Clock designates a clock cell")]
unsafe fn retire_deadline(provider: &Provider, token: u64) {
    if owns(provider) {
        // SAFETY: the provided Clock pins its cell.
        let Cell::Clock(clock) = (unsafe { cell(provider.state) }) else {
            unreachable!("a Clock designates a clock cell");
        };
        let mut clock = lock(clock);
        clock.timers.retain(|&(_, _, t)| t != token);
        drop(clock);
        lock(&quiet::AUTO_TIMERS).remove(&token);
    }
}

pub(super) fn deadline(request: &Request) -> u64 {
    if request.buffer.len < 8 {
        return 0;
    }
    // SAFETY: SLEEP_UNTIL carries its eight-byte deadline in the buffer.
    unsafe { request.buffer.data.cast::<u64>().read_unaligned() }
}

pub(super) fn wait_sleep(
    state: *mut u8,
    clock: &Mutex<ClockCell>,
    request: &Request,
    token: u64,
    wall: bool,
) -> Wait {
    let at = deadline(request);
    let mut clock = lock(clock);
    let reached = if wall {
        at <= clock.wall
    } else {
        at <= clock.mono
    };
    if reached || !live(state, request.handle) {
        return Wait::default();
    }
    let auto = clock.auto_advance;
    if wall {
        if !clock.wall_timers.iter().any(|&(_, t)| t == token) {
            clock.wall_timers.push((at, token));
        }
    } else if !clock.timers.iter().any(|&(_, _, t)| t == token) {
        let registration = clock.next_registration();
        clock.timers.push((at, registration, token));
    }
    drop(clock);
    if auto {
        quiet::register(&quiet::AUTO_TIMERS, token, state);
    }
    Wait {
        kind: WAIT_PARK,
        deadline_ns: 0,
    }
}

/// The clock and deadline from the served call's adapter (NOTES 35).
/// # Safety
/// `request` is a pinned call on a port of this vocabulary.
pub(super) unsafe fn call_until(vocab: Vocab, request: &Request) -> Option<(Provider, u64, u64)> {
    // SAFETY: the adapters pin the request type selected by the operation.
    let until = unsafe {
        match (vocab, request.operation) {
            (Vocab::Exec, EXEC_WAIT) => (*request.path.cast::<Call<ProcCall>>()).data.until,
            (Vocab::Net, op) if unix_operation(op) => (*request.path.cast::<UnixRequest>()).until,
            (Vocab::Net, op) if udp_operation(op) => {
                hirsel_rt_host::udp_net::served::until(request)
            }
            (Vocab::Net, _) | (Vocab::Exec, RECV_BOUNDED | SEND_PAIR) => {
                (*request.path.cast::<hirsel_rt_host::net::NetworkRequest>()).until
            }
            _ => None,
        }
    };
    #[cfg(feature = "record")]
    let until = until.map(|(provider, handle, at)| {
        let (provider, handle) = crate::tape::clock_grants::local_source(&provider, handle)
            .unwrap_or((provider, handle));
        (provider, handle, at)
    });
    until
}

/// `provide.clock(start_mono_ns, start_wall_ms) -> (Clock, ClockHand)`.
/// # Safety
/// Context is running.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_provide_clock(
    context: *mut Context,
    mono: u64,
    wall: u64,
    _site: u64,
) -> Outcome {
    // SAFETY: forwarded.
    let files = unsafe { files(context) };
    // SAFETY: forwarded.
    let (cells, provider) = match unsafe {
        Cells::add(
            files.registry.run_grants(),
            context,
            || {
                Cell::Clock(Mutex::new(ClockCell {
                    mono,
                    boot: mono,
                    wall,
                    ..ClockCell::default()
                }))
            },
            PROVIDE_CELL,
        )
    } {
        Ok(provider) => provider,
        Err(refused) => return refused,
    };
    let grants = cells.designate(files, provider, Some(CLOSE_CELL));
    #[cfg(feature = "record")]
    {
        // SAFETY: this task owns its Unit's files. The cell and its grant were
        // admitted above, and no shared borrow of the registry remains.
        let registry = unsafe { &mut (*host_file::files(context)).registry };
        crate::tape::clock_grants::created(registry, grants.value, provider);
    }
    grants
}

/// Bind a deterministic auto-advancing `SimClock` for a test entry parameter.
/// Starts at `(start_mono_ns, start_wall_ms)` and auto-advances on idle.
/// # Safety
/// Context is running inside the entry trampoline.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_entry_sim_clock(
    context: *mut Context,
    start_mono_ns: u64,
    start_wall_ms: u64,
) -> u64 {
    // SAFETY: forwarded.
    let files = unsafe { files(context) };
    let (cells, provider) = Cells::add_entry(files.registry.run_grants(), || {
        Cell::Clock(Mutex::new(ClockCell {
            mono: start_mono_ns,
            boot: start_mono_ns,
            wall: start_wall_ms,
            auto_advance: true,
            ..ClockCell::default()
        }))
    });
    // The first SimClock entry cell stamps a SimTelemetry sink.
    let _ = SIM_TELEMETRY_CLOCK.compare_exchange(
        0,
        provider.0.state as usize,
        std::sync::atomic::Ordering::Relaxed,
        std::sync::atomic::Ordering::Relaxed,
    );
    let grants = cells.designate(files, provider, None);
    #[cfg(feature = "record")]
    {
        // SAFETY: this task owns its Unit's files, and no shared borrow remains.
        let registry = unsafe { &mut (*host_file::files(context)).registry };
        crate::tape::clock_grants::created(registry, grants.value, provider);
    }
    grants.value
}

/// The run's first `SimClock` entry cell, whose `mono` stamps a `SimTelemetry` sink;
/// 0 for none. Cleared when its cell is withdrawn.
pub(super) static SIM_TELEMETRY_CLOCK: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);

/// A `SimTelemetry` stamp: the bound SimClock's monotonic reading, or 0 for a test
/// that takes no SimClock. Never the host clock.
fn sim_telemetry_stamp() -> u64 {
    let state = SIM_TELEMETRY_CLOCK.load(std::sync::atomic::Ordering::Relaxed);
    if state == 0 {
        return 0;
    }
    // SAFETY: an entry cell stays placed until run teardown, which clears the word
    // before freeing it; guest code that stamps runs before teardown.
    match unsafe { cell(state as *mut u8) } {
        Cell::Clock(clock) => lock(clock).mono,
        _ => 0,
    }
}

/// Bind a deterministic `SimTelemetry` for a test entry parameter: the process's
/// records are stamped by the test's first `SimClock` (0 before one binds), never
/// the host clock, and go to the launcher's region or nowhere (CA-verification V4
/// Tier 2). Telemetry operations ignore the parameter's value, so the host grant
/// `granted` passes through.
/// # Safety
/// Context is running inside the entry trampoline.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_entry_sim_telemetry(
    _context: *mut Context,
    granted: u64,
) -> u64 {
    hirsel_rt_kernel::telemetry::bind_sim(sim_telemetry_stamp);
    granted
}

/// `clock.idle(mut h) -> Option[u64] waits`: parks until the run is quiescent,
/// then answers the earliest deadline still waited on (`written` 1), or none.
/// # Safety
/// Context is running and `hand` is a live ClockHand.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_clock_idle(
    context: *mut Context,
    hand: u64,
    site: u64,
) -> Outcome {
    // SAFETY: forwarded.
    unsafe { idle(context, hand, site, 0) }
}

/// `CLOCK_IDLE`'s request mode for `clock.idle_armed`.
pub(super) const IDLE_ARMED: u8 = 1;

/// `clock.idle_armed(mut h) -> Option[u64] waits`: as `clock.idle`, but a
/// quiescence wakes it only while a deadline is waited on on its clock. With
/// none, it stays parked and the run decides as if it were not there.
/// # Safety
/// Context is running and `hand` is a live ClockHand.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_clock_idle_armed(
    context: *mut Context,
    hand: u64,
    site: u64,
) -> Outcome {
    // SAFETY: forwarded.
    unsafe { idle(context, hand, site, IDLE_ARMED) }
}

/// # Safety
/// As `hirsel_core_clock_idle`.
unsafe fn idle(context: *mut Context, hand: u64, site: u64, mode: u8) -> Outcome {
    // SAFETY: forwarded; the hand's provider is pinned for the run.
    unsafe {
        let (provider, handle) = files(context).registry.resolve(hand);
        #[cfg(feature = "record")]
        let (provider, handle) = crate::tape::clock_grants::idle_source(provider, handle);
        let mut request = Request {
            operation: CLOCK_IDLE,
            mode,
            handle,
            path: ptr::null(),
            path_len: 0,
            buffer: Buffer {
                data: ptr::null_mut(),
                len: 0,
                capacity: 0,
            },
            site,
        };
        drive(context, &provider, &mut request, None)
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
    /// `clock.idle` waits: the token, whether quiescence has woken it, and
    /// whether it is an `idle_armed` wait, woken only while a deadline is waited on.
    pub(super) idle: Vec<(u64, bool, bool)>,
    /// True for a test-entry `SimClock`: advances automatically to the earliest
    /// pending deadline on quiescence.
    pub(super) auto_advance: bool,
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
#[expect(clippy::unreachable, reason = "a Clock designates a clock cell")]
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
    at: u64,
    observed: bool,
    readies: &hirsel_rt_kernel::readiness::Readies,
    token: u64,
) -> Option<channel_clock::Arm> {
    // SAFETY: the provided capability pins the clock slot through the wait.
    let mut clock = unsafe { lock(&*clock_cell(this)) };
    let passed = at <= clock.mono || !live(this.1, this.2);
    if passed && !observed {
        return None;
    }
    let sequence = match clock.try_next_registration() {
        Ok(sequence) => sequence,
        Err(stop) => {
            drop(clock);
            hirsel_rt_kernel::run_stop::raise(stop)
        }
    };
    let key = (at, sequence);
    if passed {
        readies.push(token);
    } else {
        clock.channel_timers.insert(key, readies, token);
        let auto = clock.auto_advance;
        drop(clock);
        if auto {
            quiet::register(&quiet::AUTO_TIMERS, token, this.1);
        }
    }
    Some(channel_clock::Arm::new(
        this.0,
        key,
        token,
        channel_clock_retire,
    ))
}

/// # Safety
/// The dispatcher retires the wait before releasing its clock registry.
unsafe fn channel_clock_retire(
    cell: *const (),
    key: (u64, u64),
    token: u64,
    readies: &hirsel_rt_kernel::readiness::Readies,
) {
    let clock = unsafe { &*cell.cast::<Mutex<ClockCell>>() };
    lock(clock).channel_timers.retire(key, readies, token);
    lock(&quiet::AUTO_TIMERS).remove(&token);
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
            clock.channel_timers.fire_first();
        }
        hirsel_rt_kernel::readiness::hirsel_core_ready(token);
    }
    while clock
        .channel_timers
        .first()
        .is_some_and(|(at, _)| at <= now)
    {
        clock.channel_timers.fire_first();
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
        hirsel_rt_kernel::provider::deadline::DeadlineSite::Served {
            operation: request.operation,
            resume,
        }
        .query(until, token)
    };
    match due {
        hirsel_rt_kernel::provider::deadline::Due::Passed => {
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
