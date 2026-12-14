use crate::{
    arrivals::ArrivalLaneKey,
    clock::{
        DueEvent, EventDomain, ImmediateWake, SimClockConfig, WallTimerEntry, WokenIdleWaiter,
    },
    coordinator::{QuiescenceStep, SimCoordinator, SimMove},
    net::{SimNetOwner, SimNetWake, SimSocketId},
    trace::{SimDeadlock, SimOutsideWait},
    udp::{SimUdpSteer, SimUdpWake},
};
use hirsel_rt_kernel::{
    provider::{IoError, Outcome, Request, Step},
    readiness::{Readies, hirsel_core_ready},
    run_stop::{RunEnd, Stop},
    sim_hooks::{
        CrossingKind, CrossingPoint, SimArrival, SimClockId, SimEventSeq, SimHooks, SimHooksGuard,
        SimNetAddr, SimObjectId, SimUdpCreateOpts, SimUdpRxDesc, SimUdpTxDesc, SimUnitId,
        WorldProviderKind, install_sim_hooks,
    },
    unit::{SimWakeGuard, UnitKey, Wake, install_sim_wake},
    units::{
        PoolHooks, Ready, SimPoolHooks, SimPoolHooksGuard,
        directory::Job,
        install_sim_pool_hooks,
        poll::push_unit_arrival_by_key,
        sim::{
            self as kernel_sim, SimDriver, SimLaunchOutcome, SimNext, mark_unit_queued,
            park_current_turn, wake_unit_phase, yield_current_unit,
        },
    },
};
use std::{cell::RefCell, collections::VecDeque, net::SocketAddr};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SimHookCounters {
    pub park_deadlines: Vec<Option<u64>>,
    pub yield_count: u64,
    pub woken_keys: Vec<UnitKey>,
    pub stop_notified: u64,
    pub arrivals_intercepted: u64,
    pub arrivals_delivered: u64,
    pub quiescence_advances: u64,
    pub skew_events_fired: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SimRunOutcome {
    Exited(u8),
    Stopped(Stop),
    /// Deadlock proven: no simulated move is left and no live Unit holds
    /// outside work that could wake it.
    Deadlock(SimDeadlock),
    /// No simulated move is left, but outside work can still wake a live Unit,
    /// so deadlock is unproven and the run is incomplete evidence.
    OutsideWait(SimOutsideWait),
}

pub struct SimRunResult {
    pub outcome: SimRunOutcome,
    pub coordinator: SimCoordinator,
    pub counters: SimHookCounters,
}

struct ActiveState {
    coordinator: SimCoordinator,
    counters: SimHookCounters,
    ready_events: VecDeque<(u64, Ready)>,
    quiescence: Option<Quiescence>,
    /// Waiters that began outside work during this session, each once.
    outside_work: Vec<Readies>,
}

/// The diagnostic the driver built when it ended the run at quiescence.
enum Quiescence {
    Deadlock(SimDeadlock),
    OutsideWait(SimOutsideWait),
}

thread_local! {
    static ACTIVE: RefCell<Option<ActiveState>> = const { RefCell::new(None) };
}

fn with_active<R>(f: impl FnOnce(&mut ActiveState) -> R) -> R {
    ACTIVE.with(|cell| {
        let mut slot = cell.borrow_mut();
        #[expect(
            clippy::expect_used,
            reason = "installed sim hooks are only live while SimSession holds ACTIVE"
        )]
        let state = slot.as_mut().expect("active SimSession");
        f(state)
    })
}

fn apply_due_events(t_world: u64, due: Vec<DueEvent>) {
    for ev in due {
        match ev {
            DueEvent::ClockStep { .. } => {}
            DueEvent::ClockTimer { token, unit, .. } => {
                if token != 0 {
                    hirsel_core_ready(token);
                }
                if let Some(unit) = unit {
                    wake_sim_unit_key(unit);
                }
            }
            DueEvent::ChannelTimer {
                readies,
                token,
                unit,
                ..
            } => {
                readies.push(token);
                if let Some(unit) = unit {
                    wake_sim_unit_key(unit);
                }
            }
            DueEvent::WorldProvider(ev) => {
                let target = ev.target_unit;
                (ev.payload)(t_world);
                if let Some(unit) = target {
                    wake_sim_unit_key(unit);
                }
            }
        }
    }
}

fn apply_wall_timers(due: Vec<WallTimerEntry>) {
    for ev in due {
        if ev.token != 0 {
            hirsel_core_ready(ev.token);
        }
        if let Some(unit) = ev.unit {
            wake_sim_unit_key(unit);
        }
    }
}

fn apply_woken_idle(woken: Vec<WokenIdleWaiter>) {
    for waiter in woken {
        if waiter.token != 0 {
            hirsel_core_ready(waiter.token);
        }
        if let Some(unit) = waiter.unit {
            wake_sim_unit_key(unit);
        }
    }
}

fn apply_immediate_wakes(wakes: Vec<ImmediateWake>) {
    for wake in wakes {
        if let Some(payload) = wake.payload {
            payload();
        }
        if wake.token != 0 {
            hirsel_core_ready(wake.token);
        }
        if let Some(unit) = wake.target_unit {
            wake_sim_unit_key(unit);
        }
    }
}

fn wake_sim_unit_key(unit: SimUnitId) {
    let key = with_active(|state| {
        if state.coordinator.is_unit_parked(unit) {
            state.coordinator.wake_unit(unit);
        }
        state.coordinator.unit_key_for(unit)
    });
    if let Some(key) = key {
        mark_unit_queued(key);
    }
}

fn hook_on_crossing(point: CrossingPoint) {
    let skew_target = with_active(|state| {
        state.coordinator.record_crossing(point);
        if matches!(point.kind, CrossingKind::UnitEnd(_)) {
            return None;
        }
        state.coordinator.draw_crossing_skew_target()
    });

    if let Some(target_t) = skew_target {
        // Eagerly fire every crossed timer/world event at `T_e <= target_t` in
        // ascending timestamp order (with seeded Fisher-Yates tie-breaks per
        // equal timestamp) before yielding — never silently skip past `T_e`.
        loop {
            let next = with_active(|state| {
                let res = state.coordinator.pop_next_crossed_events(target_t);
                if let Some((_, ref due)) = res {
                    state.counters.skew_events_fired += due.len() as u64;
                }
                res
            });
            match next {
                Some((t_e, due)) => apply_due_events(t_e, due),
                None => break,
            }
        }
        with_active(|state| {
            state.coordinator.advance_world_time_only(target_t);
        });
    }

    let should_yield = with_active(|state| {
        !matches!(point.kind, CrossingKind::UnitEnd(_))
            && state.coordinator.has_other_eligible_moves()
    });
    // RefCell borrow is released before any stack switch out of the Unit.
    if should_yield {
        yield_current_unit();
    }
}

fn hook_next_unit_id() -> SimUnitId {
    with_active(|state| state.coordinator.alloc_unit_id())
}

fn hook_next_object_id() -> SimObjectId {
    with_active(|state| state.coordinator.alloc_object_id())
}

fn hook_next_clock_id() -> SimClockId {
    with_active(|state| state.coordinator.alloc_clock_id())
}

fn hook_next_event_seq() -> SimEventSeq {
    with_active(|state| state.coordinator.alloc_event_seq())
}

fn hook_now_world_ns() -> u64 {
    with_active(|state| state.coordinator.now_world_ns)
}

fn hook_on_unit_spawned(key: UnitKey) -> SimUnitId {
    with_active(|state| {
        let c = &mut state.coordinator;
        let child = c.register_unit_for_key(key);
        if let Some(parent) = c.current_unit {
            let root = c.world.handover.root(parent);
            c.world.handover.roots.insert(child, root);
        }
        child
    })
}

fn hook_unit_id_for_key(key: UnitKey) -> Option<SimUnitId> {
    with_active(|state| state.coordinator.unit_id_for_key(key))
}

fn hook_current_unit_id() -> Option<SimUnitId> {
    with_active(|state| state.coordinator.current_unit)
}

fn hook_intra_unit_task_seed() -> Option<u64> {
    with_active(|state| {
        let unit = state.coordinator.current_unit?;
        Some(state.coordinator.intra_unit_task_seed(unit))
    })
}

fn hook_enqueue_arrival(lane: ArrivalLaneKey, arrival: SimArrival) -> Result<(), SimArrival> {
    with_active(|state| {
        state.counters.arrivals_intercepted += 1;
        state.coordinator.enqueue_sim_arrival(lane, arrival);
    });
    Ok(())
}

fn hook_register_object(addr: usize) -> SimObjectId {
    with_active(|state| state.coordinator.register_object_addr(addr))
}

fn hook_object_id(addr: usize) -> SimObjectId {
    with_active(|state| state.coordinator.object_id_for_addr(addr))
}

fn hook_unregister_object(addr: usize) {
    with_active(|state| state.coordinator.unregister_object_addr(addr));
}

fn hook_clock_create(start_mono_ns: u64, start_wall_ms: u64, auto_advance: bool) -> SimClockId {
    with_active(|state| {
        state.coordinator.create_clock(SimClockConfig {
            start_mono_ns,
            start_wall_ms,
            rate_ppm: 0,
            auto_advance,
        })
    })
}

fn hook_clock_mono_ns(clock: SimClockId) -> u64 {
    with_active(|state| state.coordinator.world.clock.mono_ns(clock).unwrap_or(0))
}

fn hook_clock_boot_ns(clock: SimClockId) -> u64 {
    with_active(|state| state.coordinator.world.clock.boot_ns(clock).unwrap_or(0))
}

fn hook_clock_wall_ms(clock: SimClockId) -> u64 {
    with_active(|state| state.coordinator.world.clock.wall_ms(clock).unwrap_or(0))
}

fn hook_clock_advance_to(clock: SimClockId, mono_ns: u64, boot_ns: Option<u64>) {
    let (now, due) = with_active(|state| {
        let now = state.coordinator.now_world_ns;
        let due = state
            .coordinator
            .world
            .clock
            .advance_clock_to(clock, mono_ns, boot_ns);
        for ev in &due {
            if let Some(u) = ev.target_unit() {
                let _ = state.coordinator.wake_unit(u);
            }
        }
        (now, due)
    });
    apply_due_events(now, due);
}

fn hook_clock_set_wall(clock: SimClockId, wall_ms: u64) {
    let due = with_active(|state| {
        let due = state.coordinator.world.clock.set_wall_ms(clock, wall_ms);
        for ev in &due {
            if let Some(u) = ev.unit {
                let _ = state.coordinator.wake_unit(u);
            }
        }
        due
    });
    apply_wall_timers(due);
}

fn hook_clock_wait_sleep(clock: SimClockId, deadline: u64, token: u64, wall: bool) -> bool {
    with_active(|state| {
        let seq = state.coordinator.alloc_event_seq();
        let unit = state.coordinator.current_unit;
        if wall {
            state
                .coordinator
                .world
                .clock
                .register_wall_timer(clock, deadline, seq, token, unit)
        } else {
            state
                .coordinator
                .world
                .clock
                .register_monotonic_timer(clock, deadline, seq, token, unit, false)
        }
    })
}

fn hook_clock_arm_channel(
    clock: SimClockId,
    deadline_ns: u64,
    observed: bool,
    readies: &Readies,
    token: u64,
) -> Option<(u64, u64)> {
    let res = with_active(|state| {
        let seq = state.coordinator.alloc_event_seq();
        let unit = state.coordinator.current_unit;
        state.coordinator.world.clock.register_channel_timer(
            clock,
            deadline_ns,
            seq,
            observed,
            readies,
            token,
            unit,
        )
    });
    let (key, passed) = res?;
    if passed {
        readies.push(token);
    }
    Some(key)
}

fn hook_clock_wait_idle(clock: SimClockId, token: u64, armed_only: bool) -> bool {
    with_active(|state| {
        let seq = state.coordinator.alloc_event_seq();
        let unit = state.coordinator.current_unit;
        state
            .coordinator
            .world
            .clock
            .register_idle_waiter(clock, token, armed_only, unit, seq)
    })
}

fn hook_clock_take_idle_answer(clock: SimClockId, token: u64) -> Option<u64> {
    with_active(|state| state.coordinator.world.clock.take_idle_answer(clock, token))
}

fn hook_clock_cancel_wait(clock: SimClockId, token: u64) {
    with_active(|state| state.coordinator.world.clock.cancel_wait(clock, token));
}

fn hook_clock_withdraw(clock: SimClockId) {
    let (now, due) = with_active(|state| {
        let now = state.coordinator.now_world_ns;
        let due = state.coordinator.world.clock.withdraw_clock(clock);
        for ev in &due {
            if let Some(u) = ev.target_unit() {
                let _ = state.coordinator.wake_unit(u);
            }
        }
        (now, due)
    });
    apply_due_events(now, due);
}

fn hook_clock_bind_telemetry(clock: SimClockId) {
    with_active(|state| {
        state
            .coordinator
            .world
            .clock
            .bind_telemetry_clock_if_unset(clock);
    });
}

fn hook_bind_sim_telemetry() {
    with_active(|state| state.coordinator.world.clock.bind_telemetry());
}

pub fn with_active_world<R>(f: impl FnOnce(&mut crate::clock::SimWorld) -> R) -> Option<R> {
    ACTIVE.with(|cell| {
        let mut slot = cell.borrow_mut();
        let state = slot.as_mut()?;
        Some(f(&mut state.coordinator.world))
    })
}

mod handover;
mod providers;
mod tcp_options;
use providers::*;
use tcp_options::*;

fn hook_sim_telemetry_stamp() -> Option<u64> {
    with_active(|state| state.coordinator.world.clock.telemetry_stamp())
}

fn hook_pool_park(deadline: Option<u64>) {
    with_active(|state| state.counters.park_deadlines.push(deadline));
    // RefCell borrow is released before switching off the Unit stack.
    park_current_turn(deadline);
}

fn hook_pool_maybe_yield() {
    let should_yield = with_active(|state| {
        state.counters.yield_count += 1;
        state
            .coordinator
            .record_crossing(CrossingPoint::after(CrossingKind::StepSlice, None));
        state.coordinator.has_other_eligible_moves()
    });
    // RefCell borrow is released before switching off the Unit stack.
    if should_yield {
        yield_current_unit();
    }
}

fn hook_on_outside_begin(readies: &Readies) {
    with_active(|state| {
        state.outside_work.retain(|open| open.outside());
        let wake: &hirsel_rt_kernel::readiness::SchedulerWake = readies;
        if !state
            .outside_work
            .iter()
            .any(|open| std::ptr::eq::<hirsel_rt_kernel::readiness::SchedulerWake>(&**open, wake))
        {
            state.outside_work.push(readies.clone());
        }
    });
}

/// Whether open outside work can still wake the simulated world, with the live
/// Units it is attributed to. Only work whose issuing Unit has finished is
/// excluded: deadlock needs proof that nothing outside can wake a live Unit.
fn open_outside_work(state: &mut ActiveState) -> Option<Vec<SimUnitId>> {
    state.outside_work.retain(|open| open.outside());
    let mut blocking = false;
    let mut units = std::collections::BTreeSet::new();
    for open in &state.outside_work {
        match state.coordinator.unit_id_for_key(open.unit_key()) {
            Some(id) if state.coordinator.is_unit_done(id) => {}
            Some(id) => {
                blocking = true;
                units.insert(id);
            }
            None => blocking = true,
        }
    }
    blocking.then(|| units.into_iter().collect())
}

fn hook_pool_has_ready() -> bool {
    with_active(|state| !state.ready_events.is_empty())
}

fn hook_pool_take_ready(each: &mut dyn FnMut(u64, Ready)) {
    let drained: Vec<(u64, Ready)> = with_active(|state| state.ready_events.drain(..).collect());
    for (tag, ready) in drained {
        each(tag, ready);
    }
}

fn hook_wake_unit(key: UnitKey) {
    let _ = wake_unit_phase(key);
    with_active(|state| {
        state.counters.woken_keys.push(key);
        if let Some(sim_id) = state.coordinator.unit_id_for_key(key) {
            state.coordinator.wake_unit(sim_id);
        }
    });
}

fn hook_wake_stop(_end: &RunEnd) {
    with_active(|state| state.counters.stop_notified += 1);
}

fn hook_spin_peer(_key: UnitKey, _ready: &mut dyn FnMut() -> bool) -> bool {
    // Disables `spin_connection` completely under `--sim`.
    false
}

fn hook_park_receiver() {
    hook_pool_park(None);
}

static SIM_HOOKS_TABLE: SimHooks = SimHooks {
    handover: handover::dispatch,
    on_crossing: hook_on_crossing,
    next_unit_id: hook_next_unit_id,
    next_object_id: hook_next_object_id,
    next_clock_id: hook_next_clock_id,
    next_event_seq: hook_next_event_seq,
    now_world_ns: hook_now_world_ns,
    on_unit_spawned: hook_on_unit_spawned,
    on_outside_begin: hook_on_outside_begin,
    unit_id_for_key: hook_unit_id_for_key,
    current_unit_id: hook_current_unit_id,
    intra_unit_task_seed: hook_intra_unit_task_seed,
    enqueue_arrival: hook_enqueue_arrival,
    register_object: hook_register_object,
    object_id: hook_object_id,
    unregister_object: hook_unregister_object,
    clock_create: hook_clock_create,
    clock_mono_ns: hook_clock_mono_ns,
    clock_boot_ns: hook_clock_boot_ns,
    clock_wall_ms: hook_clock_wall_ms,
    clock_advance_to: hook_clock_advance_to,
    clock_set_wall: hook_clock_set_wall,
    clock_wait_sleep: hook_clock_wait_sleep,
    clock_arm_channel: hook_clock_arm_channel,
    clock_wait_idle: hook_clock_wait_idle,
    clock_take_idle_answer: hook_clock_take_idle_answer,
    clock_cancel_wait: hook_clock_cancel_wait,
    clock_withdraw: hook_clock_withdraw,
    clock_bind_telemetry: hook_clock_bind_telemetry,
    bind_sim_telemetry: hook_bind_sim_telemetry,
    sim_telemetry_stamp: hook_sim_telemetry_stamp,
    net_listen: hook_net_listen,
    net_connect: hook_net_connect,
    net_listen_with: hook_net_listen_with,
    net_connect_with: hook_net_connect_with,
    net_tcp_set_option: hook_net_tcp_set_option,
    net_tcp_quick_ack: hook_net_tcp_quick_ack,
    net_tcp_options: hook_net_tcp_options,
    net_tcp_info: hook_net_tcp_info,
    net_recv_stamped: hook_net_recv_stamped,
    net_socket_meta: hook_net_socket_meta,
    net_shared_open: hook_net_shared_open,
    net_shared_close: hook_net_shared_close,
    net_shared_pending: hook_net_shared_pending,
    net_shared_add_member: hook_net_shared_add_member,
    net_shared_credit: hook_net_shared_credit,
    net_shared_remove_member: hook_net_shared_remove_member,
    net_shared_take: hook_net_shared_take,
    net_shared_add_writer: hook_net_shared_add_writer,
    net_shared_remove_writer: hook_net_shared_remove_writer,
    net_shared_send: hook_net_shared_send,
    net_shared_writable: hook_net_shared_writable,
    net_shared_tx_stamp: hook_net_shared_tx_stamp,
    net_shared_tx_stamps_dropped: hook_net_shared_tx_stamps_dropped,
    net_accept: hook_net_accept,
    net_recv_ready: hook_net_recv_ready,
    net_recv: hook_net_recv,
    net_send: hook_net_send,
    net_local_addr: hook_net_local_addr,
    net_peer_addr: hook_net_peer_addr,
    net_resolve: hook_net_resolve,
    net_abort: hook_net_abort,
    net_release: hook_net_release,
    net_detach: hook_net_detach,
    net_attach: hook_net_attach,
    net_control: hook_net_control,
    udp_create: hook_udp_create,
    udp_local_addr: hook_udp_local_addr,
    udp_send: hook_udp_send,
    udp_recv: hook_udp_recv,
    udp_abort: hook_udp_abort,
    udp_release: hook_udp_release,
    udp_detach: hook_udp_detach,
    udp_attach: hook_udp_attach,
    fs_request: hook_fs_request,
    fs_abort: hook_fs_abort,
};

static SIM_POOL_HOOKS_TABLE: PoolHooks = PoolHooks::for_sim(SimPoolHooks {
    park: hook_pool_park,
    maybe_yield: hook_pool_maybe_yield,
    has_ready: hook_pool_has_ready,
    take_ready: hook_pool_take_ready,
});

static SIM_WAKE_TABLE: Wake = Wake {
    unit: hook_wake_unit,
    stop: hook_wake_stop,
    spin_peer: hook_spin_peer,
    park_receiver: hook_park_receiver,
};

/// Scoped single-thread simulator session installing `SimHooks`, `PoolHooks`,
/// and `Wake` callbacks on the current OS thread and restoring them on drop.
pub struct SimSession {
    previous: Option<ActiveState>,
    finished: bool,
    _sim_guard: SimHooksGuard,
    _pool_guard: SimPoolHooksGuard,
    _wake_guard: SimWakeGuard,
}

impl SimSession {
    pub fn enter(coordinator: SimCoordinator) -> Self {
        let previous = ACTIVE.with(|cell| {
            cell.borrow_mut().replace(ActiveState {
                coordinator,
                counters: SimHookCounters::default(),
                ready_events: VecDeque::new(),
                quiescence: None,
                outside_work: Vec::new(),
            })
        });
        let sim_guard = install_sim_hooks(&SIM_HOOKS_TABLE);
        let pool_guard = install_sim_pool_hooks(&SIM_POOL_HOOKS_TABLE);
        let wake_guard = install_sim_wake(&SIM_WAKE_TABLE);
        Self {
            previous,
            finished: false,
            _sim_guard: sim_guard,
            _pool_guard: pool_guard,
            _wake_guard: wake_guard,
        }
    }

    pub fn with_coordinator<R>(&self, f: impl FnOnce(&mut SimCoordinator) -> R) -> R {
        with_active(|state| f(&mut state.coordinator))
    }

    pub fn push_ready(&self, tag: u64, ready: Ready) {
        with_active(|state| state.ready_events.push_back((tag, ready)));
    }

    pub fn counters(&self) -> SimHookCounters {
        with_active(|state| state.counters.clone())
    }

    pub fn finish(self) -> (SimCoordinator, SimHookCounters) {
        let (coordinator, counters, _) = self.finish_inner();
        (coordinator, counters)
    }

    fn finish_inner(mut self) -> (SimCoordinator, SimHookCounters, Option<Quiescence>) {
        self.finished = true;
        let taken = ACTIVE.with(|cell| {
            let previous = self.previous.take();
            std::mem::replace(&mut *cell.borrow_mut(), previous)
        });
        #[expect(
            clippy::expect_used,
            reason = "SimSession installed ACTIVE on entry and owns it until finish/drop"
        )]
        let state = taken.expect("active SimSession");
        (state.coordinator, state.counters, state.quiescence)
    }
}

impl Drop for SimSession {
    fn drop(&mut self) {
        if !self.finished {
            ACTIVE.with(|cell| {
                *cell.borrow_mut() = self.previous.take();
            });
        }
    }
}

struct SessionDriver;

impl SimDriver for SessionDriver {
    fn on_unit_yielded(&mut self, key: UnitKey) {
        with_active(|state| {
            if let Some(id) = state.coordinator.unit_id_for_key(key) {
                state.coordinator.yield_unit(id);
            }
        });
    }

    fn on_unit_parked(&mut self, key: UnitKey, deadline: Option<u64>) {
        let already_due = with_active(|state| {
            if let Some(id) = state.coordinator.unit_id_for_key(key) {
                !state.coordinator.park_unit_with_deadline(id, deadline)
            } else {
                false
            }
        });
        if already_due {
            mark_unit_queued(key);
        }
    }

    fn on_unit_finished(&mut self, key: UnitKey) {
        with_active(|state| {
            if let Some(id) = state.coordinator.unit_id_for_key(key) {
                state.coordinator.finish_unit(id);
            }
        });
    }

    fn next_step(&mut self) -> SimNext {
        with_active(|state| state.coordinator.check_handover());
        enum Action {
            Run(UnitKey, SimUnitId),
            Deliver(ArrivalLaneKey, Option<SimArrival>),
            Immediate(Vec<ImmediateWake>),
            WokeIdle(Vec<WokenIdleWaiter>),
            AdvancedWorld(u64, Vec<DueEvent>),
            AdvancedWall(Vec<WallTimerEntry>),
            CheckPhase4,
            Done,
        }

        let action = with_active(|state| match state.coordinator.pick_next_move() {
            Some(SimMove::RunUnit(sim_id)) => {
                if let Some(key) = state.coordinator.unit_key_for(sim_id)
                    && state.coordinator.mark_running(sim_id)
                {
                    Action::Run(key, sim_id)
                } else {
                    Action::Deliver(ArrivalLaneKey::HelperCancel { child: sim_id }, None)
                }
            }
            Some(SimMove::DeliverArrival(lane)) => {
                let payload = state
                    .coordinator
                    .pop_arrival(lane)
                    .and_then(|held| held.payload);
                state.counters.arrivals_delivered += 1;
                Action::Deliver(lane, payload)
            }
            None => {
                if !state.coordinator.world.immediate_wakes_empty() {
                    let wakes = state.coordinator.world.clock.drain_immediate_wakes();
                    return Action::Immediate(wakes);
                }
                if !state.coordinator.has_live_units() {
                    return Action::Done;
                }
                match state.coordinator.advance_quiescent() {
                    QuiescenceStep::WokeIdle(woken) => {
                        state.counters.quiescence_advances += 1;
                        Action::WokeIdle(woken)
                    }
                    QuiescenceStep::AdvancedWorld { to_world_ns, due } => {
                        state.counters.quiescence_advances += 1;
                        Action::AdvancedWorld(to_world_ns, due)
                    }
                    QuiescenceStep::AdvancedWall { due, .. } => {
                        state.counters.quiescence_advances += 1;
                        Action::AdvancedWall(due)
                    }
                    QuiescenceStep::CheckLegacyServersOrDeadlock => Action::CheckPhase4,
                }
            }
        });

        match action {
            Action::Run(key, sim_id) => SimNext::Run(key, sim_id),
            Action::Done => SimNext::Done,
            Action::Immediate(wakes) => {
                apply_immediate_wakes(wakes);
                SimNext::Delivered
            }
            Action::WokeIdle(woken) => {
                apply_woken_idle(woken);
                SimNext::Delivered
            }
            Action::AdvancedWorld(to_world_ns, due) => {
                apply_due_events(to_world_ns, due);
                SimNext::Delivered
            }
            Action::AdvancedWall(due) => {
                apply_wall_timers(due);
                SimNext::Delivered
            }
            Action::CheckPhase4 => {
                let woke_legacy =
                    hirsel_rt_kernel::cell::quiesce(hirsel_rt_kernel::cell::Scope::All);
                if woke_legacy {
                    return SimNext::Delivered;
                }
                with_active(|state| {
                    if !state.coordinator.is_quiescent() {
                        SimNext::Delivered
                    } else if state.coordinator.has_live_units() {
                        // Deadlock needs proof that nothing outside the simulated
                        // world can wake a live Unit: host work begun with
                        // `tasks::Outside` completes from beyond the simulator.
                        if let Some(awaiting_outside) = open_outside_work(state) {
                            let wait = state.coordinator.build_outside_wait(awaiting_outside);
                            let text = wait.to_string();
                            state.quiescence = Some(Quiescence::OutsideWait(wait));
                            SimNext::OutsideWait(text)
                        } else {
                            let dl = state.coordinator.build_deadlock();
                            let text = dl.to_string();
                            state.quiescence = Some(Quiescence::Deadlock(dl));
                            SimNext::Deadlock(text)
                        }
                    } else {
                        SimNext::Done
                    }
                })
            }
            Action::Deliver(lane, payload) => {
                // RefCell borrow is dropped BEFORE delivering into target port so
                // `publish_direct -> wake_key -> hook_wake_unit` can safely borrow ACTIVE.
                if let Some(payload) = payload {
                    payload.deliver();
                }
                let wake_key = with_active(|state| {
                    let target = lane.target_unit();
                    if state.coordinator.is_unit_parked(target) {
                        state.coordinator.wake_unit(target);
                        state.coordinator.unit_key_for(target)
                    } else {
                        None
                    }
                });
                if let Some(key) = wake_key {
                    mark_unit_queued(key);
                }
                SimNext::Delivered
            }
        }
    }

    fn live_unit_keys(&self) -> Vec<UnitKey> {
        with_active(|state| state.coordinator.live_unit_keys())
    }

    fn on_teardown(&mut self) {
        with_active(|state| state.coordinator.clear_in_flight());
    }
}

pub fn launch_sim(
    seed: u64,
    root_limit: u64,
    run: &(dyn Fn() -> u8 + Sync),
) -> Result<SimRunResult, String> {
    launch_sim_with(SimCoordinator::new(seed), 1, root_limit, run)
}

pub fn launch_sim_with(
    coordinator: SimCoordinator,
    k: usize,
    root_limit: u64,
    run: &(dyn Fn() -> u8 + Sync),
) -> Result<SimRunResult, String> {
    let session = SimSession::enter(coordinator);
    let mut driver = SessionDriver;
    let raw = kernel_sim::launch_sim(k, root_limit, run, &mut driver)?;
    let (coordinator, counters, quiescence) = session.finish_inner();
    let outcome = map_outcome(raw, quiescence, &coordinator);
    Ok(SimRunResult {
        outcome,
        coordinator,
        counters,
    })
}

pub fn launch_sim_jobs(
    coordinator: SimCoordinator,
    root_limit: u64,
    jobs: Vec<Job>,
) -> Result<SimRunResult, String> {
    let session = SimSession::enter(coordinator);
    let mut driver = SessionDriver;
    let raw = kernel_sim::launch_sim_jobs(root_limit, jobs, &mut driver)?;
    let (coordinator, counters, quiescence) = session.finish_inner();
    let outcome = map_outcome(raw, quiescence, &coordinator);
    Ok(SimRunResult {
        outcome,
        coordinator,
        counters,
    })
}

fn map_outcome(
    raw: SimLaunchOutcome,
    quiescence: Option<Quiescence>,
    coordinator: &SimCoordinator,
) -> SimRunOutcome {
    match raw {
        SimLaunchOutcome::Exited(code) => SimRunOutcome::Exited(code),
        SimLaunchOutcome::Stopped(stop) => SimRunOutcome::Stopped(stop),
        // The driver ended the run at quiescence and kept the diagnostic it built.
        SimLaunchOutcome::Deadlock(_) | SimLaunchOutcome::OutsideWait(_) => match quiescence {
            Some(Quiescence::OutsideWait(wait)) => SimRunOutcome::OutsideWait(wait),
            Some(Quiescence::Deadlock(dl)) => SimRunOutcome::Deadlock(dl),
            None => SimRunOutcome::Deadlock(coordinator.build_deadlock()),
        },
    }
}

#[cfg(test)]
mod tests;
