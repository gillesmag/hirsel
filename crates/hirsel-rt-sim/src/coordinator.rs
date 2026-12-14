//! Single-worker deterministic `SimCoordinator` state machine.
use crate::{
    arrivals::{ArrivalLaneKey, HeldArrival, InFlightArrivals},
    chooser::{ChoiceContext, SimChooser, SimScript},
    clock::{
        DueEvent, EventDomain, ScheduledWorldEvent, SimClockConfig, SimWorld, WallTimerEntry,
        WokenIdleWaiter, WorldEventKey,
    },
    profile::{DOMAIN_UNIT_TASKS, SimProfile, SkewMode, derive_seed},
    trace::{SimDeadlock, SimDeadlockUnit, SimOutsideWait, SimTraceRecorder},
};
use hirsel_rt_kernel::{
    sim_hooks::{
        CrossingPoint, SimArrival, SimClockId, SimEventSeq, SimObjectId, SimUnitId,
        WorldProviderKind,
    },
    unit::UnitKey,
};
use std::collections::{BTreeMap, BTreeSet, HashMap};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnitSimState {
    Runnable,
    Running,
    Parked(ParkReason),
    Done,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ParkReason {
    LedgerWait,
    ClockTimer {
        clock: SimClockId,
        deadline_ns: u64,
    },
    ClockIdle {
        clock: SimClockId,
        armed_only: bool,
    },
    WorldProvider {
        kind: WorldProviderKind,
        obj: SimObjectId,
    },
    LegacyServedPort,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum SimMove {
    RunUnit(SimUnitId),
    DeliverArrival(ArrivalLaneKey),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SimUnitEntry {
    pub id: SimUnitId,
    pub state: UnitSimState,
    pub crossings: u64,
    pub last_crossing: Option<CrossingPoint>,
    pub blocked_object: Option<SimObjectId>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CrossingRecord {
    pub step: u64,
    pub unit: Option<SimUnitId>,
    pub now_world_ns: u64,
    pub point: CrossingPoint,
}

pub enum QuiescenceStep {
    WokeIdle(Vec<WokenIdleWaiter>),
    AdvancedWorld {
        to_world_ns: u64,
        due: Vec<DueEvent>,
    },
    AdvancedWall {
        to_wall_ms: u64,
        due: Vec<WallTimerEntry>,
    },
    CheckLegacyServersOrDeadlock,
}

pub struct SimCoordinator {
    pub root_seed: u64,
    pub profile: SimProfile,
    pub chooser: SimChooser,
    pub now_world_ns: u64,
    pub next_unit_id: u64,
    pub next_object_id: u64,
    pub next_clock_id: u64,
    pub next_event_seq: u64,
    pub step_count: u64,
    pub current_unit: Option<SimUnitId>,
    pub last_unit: Option<SimUnitId>,
    pub last_crossing: Option<CrossingPoint>,
    pub units: BTreeMap<SimUnitId, SimUnitEntry>,
    pub ready_units: BTreeSet<SimUnitId>,
    pub in_flight: InFlightArrivals,
    pub world: SimWorld,
    pub crossing_log: Vec<CrossingRecord>,
    pub recorder: Option<SimTraceRecorder>,
    /// Optional explicit crossing-point skew map (`crossing_step -> delta_ns`) for
    /// minimized `--sim-replay` runs; absent crossing steps use `0ns`.
    explicit_skew: Option<BTreeMap<u64, u64>>,
    pending_delta_ns: u64,
    /// Fast `UnitKey` -> `SimUnitId` lookup (never iterated for scheduling order).
    key_to_unit: HashMap<u64, SimUnitId>,
    unit_to_key: BTreeMap<SimUnitId, UnitKey>,
    object_ids: HashMap<usize, SimObjectId>,
}

impl SimCoordinator {
    pub fn new(root_seed: u64) -> Self {
        Self::with_profile(root_seed, SimProfile::from_seed(root_seed))
    }

    pub fn with_profile(root_seed: u64, profile: SimProfile) -> Self {
        let chooser = SimChooser::new(root_seed, profile.strategy, profile.max_arrival_deferral);
        Self::with_chooser(root_seed, profile, chooser)
    }

    pub fn with_script(root_seed: u64, profile: SimProfile, script: SimScript) -> Self {
        let chooser = SimChooser::from_script(root_seed, script, profile.max_arrival_deferral);
        Self::with_chooser(root_seed, profile, chooser)
    }

    fn with_chooser(root_seed: u64, profile: SimProfile, chooser: SimChooser) -> Self {
        Self {
            root_seed,
            profile,
            chooser,
            now_world_ns: 0,
            next_unit_id: 0,
            next_object_id: 0,
            next_clock_id: 0,
            next_event_seq: 0,
            step_count: 0,
            current_unit: None,
            last_unit: None,
            last_crossing: None,
            units: BTreeMap::new(),
            ready_units: BTreeSet::new(),
            in_flight: InFlightArrivals::new(),
            world: SimWorld::new(root_seed),
            crossing_log: Vec::new(),
            recorder: None,
            explicit_skew: None,
            pending_delta_ns: 0,
            key_to_unit: HashMap::new(),
            unit_to_key: BTreeMap::new(),
            object_ids: HashMap::new(),
        }
    }

    pub fn create_clock(&mut self, config: SimClockConfig) -> SimClockId {
        if !self.world.clock.primary_claimed() && self.next_clock_id == 0 {
            self.next_clock_id = 1;
            self.world.clock.configure_primary(config);
            SimClockId(0)
        } else {
            let id = self.alloc_clock_id();
            self.world.clock.insert_clock(id, config);
            id
        }
    }

    pub fn add_drifting_clock(&mut self, config: SimClockConfig) -> SimClockId {
        self.next_clock_id = self.next_clock_id.max(1);
        let id = self.alloc_clock_id();
        self.world.clock.insert_clock(id, config);
        id
    }

    pub fn schedule_world_event(
        &mut self,
        at_world_ns: u64,
        domain: EventDomain,
        object: SimObjectId,
        target_unit: Option<SimUnitId>,
        payload: impl FnOnce(u64) + Send + 'static,
    ) -> SimEventSeq {
        let seq = self.alloc_event_seq();
        self.schedule_world_event_with_seq(at_world_ns, domain, object, seq, target_unit, payload);
        seq
    }

    pub fn schedule_world_event_with_seq(
        &mut self,
        at_world_ns: u64,
        domain: EventDomain,
        object: SimObjectId,
        seq: SimEventSeq,
        target_unit: Option<SimUnitId>,
        payload: impl FnOnce(u64) + Send + 'static,
    ) {
        self.world.clock.schedule_world_event(ScheduledWorldEvent {
            at_world_ns,
            key: WorldEventKey {
                domain,
                object,
                seq,
            },
            target_unit,
            payload: Box::new(payload),
        });
    }

    pub fn enable_recording(&mut self, verbose: bool) {
        self.recorder = Some(if verbose {
            SimTraceRecorder::verbose()
        } else {
            SimTraceRecorder::compact()
        });
    }

    pub fn set_explicit_skew(&mut self, skew_overrides: BTreeMap<u64, u64>) {
        self.explicit_skew = Some(skew_overrides);
    }

    pub fn alloc_unit_id(&mut self) -> SimUnitId {
        let id = SimUnitId(self.next_unit_id);
        self.next_unit_id += 1;
        id
    }

    pub fn alloc_object_id(&mut self) -> SimObjectId {
        let id = SimObjectId(self.next_object_id);
        self.next_object_id += 1;
        id
    }

    pub fn alloc_clock_id(&mut self) -> SimClockId {
        let id = SimClockId(self.next_clock_id);
        self.next_clock_id += 1;
        id
    }

    pub fn alloc_event_seq(&mut self) -> SimEventSeq {
        let seq = SimEventSeq(self.next_event_seq);
        self.next_event_seq += 1;
        seq
    }

    pub fn intra_unit_task_seed(&self, unit: SimUnitId) -> u64 {
        derive_seed(
            DOMAIN_UNIT_TASKS,
            &[&self.root_seed.to_le_bytes(), &unit.0.to_le_bytes()],
        )
    }

    pub fn register_unit(&mut self) -> SimUnitId {
        let id = self.alloc_unit_id();
        self.units.insert(
            id,
            SimUnitEntry {
                id,
                state: UnitSimState::Runnable,
                crossings: 0,
                last_crossing: None,
                blocked_object: None,
            },
        );
        self.ready_units.insert(id);
        id
    }

    pub fn register_unit_for_key(&mut self, key: UnitKey) -> SimUnitId {
        let raw_key = key_raw(key);
        if let Some(&existing) = self.key_to_unit.get(&raw_key) {
            return existing;
        }
        let id = self.register_unit();
        self.key_to_unit.insert(raw_key, id);
        self.unit_to_key.insert(id, key);
        id
    }

    pub fn unit_id_for_key(&self, key: UnitKey) -> Option<SimUnitId> {
        if key == UnitKey::NONE {
            return None;
        }
        self.key_to_unit.get(&key_raw(key)).copied()
    }

    pub fn unit_key_for(&self, id: SimUnitId) -> Option<UnitKey> {
        self.unit_to_key.get(&id).copied()
    }

    pub fn is_unit_done(&self, id: SimUnitId) -> bool {
        self.units
            .get(&id)
            .is_some_and(|e| e.state == UnitSimState::Done)
    }

    pub fn is_unit_parked(&self, id: SimUnitId) -> bool {
        self.units
            .get(&id)
            .is_some_and(|e| matches!(e.state, UnitSimState::Parked(_)))
    }

    pub fn register_object_addr(&mut self, addr: usize) -> SimObjectId {
        let id = self.alloc_object_id();
        self.object_ids.insert(addr, id);
        id
    }

    pub fn object_id_for_addr(&mut self, addr: usize) -> SimObjectId {
        if let Some(&id) = self.object_ids.get(&addr) {
            return id;
        }
        self.register_object_addr(addr)
    }

    pub fn unregister_object_addr(&mut self, addr: usize) {
        self.object_ids.remove(&addr);
    }

    pub fn mark_running(&mut self, id: SimUnitId) -> bool {
        let Some(entry) = self.units.get_mut(&id) else {
            return false;
        };
        if entry.state != UnitSimState::Runnable {
            return false;
        }
        self.world.clock.cancel_unit_park_timer(id);
        self.ready_units.remove(&id);
        entry.state = UnitSimState::Running;
        self.current_unit = Some(id);
        self.last_unit = Some(id);
        true
    }

    pub fn yield_unit(&mut self, id: SimUnitId) -> bool {
        let Some(entry) = self.units.get_mut(&id) else {
            return false;
        };
        if entry.state != UnitSimState::Running {
            return false;
        }
        entry.state = UnitSimState::Runnable;
        if self.current_unit == Some(id) {
            self.current_unit = None;
        }
        self.ready_units.insert(id);
        true
    }

    pub fn park_unit(&mut self, id: SimUnitId, reason: ParkReason) -> bool {
        let Some(entry) = self.units.get_mut(&id) else {
            return false;
        };
        if entry.state == UnitSimState::Done {
            return false;
        }
        self.ready_units.remove(&id);
        entry.state = UnitSimState::Parked(reason);
        if self.current_unit == Some(id) {
            self.current_unit = None;
        }
        true
    }

    pub fn park_unit_with_deadline(&mut self, id: SimUnitId, deadline_ns: Option<u64>) -> bool {
        if let Some(deadline_ns) = deadline_ns {
            let seq = self.alloc_event_seq();
            let already_reached = self.world.clock.register_monotonic_timer(
                SimClockId(0),
                deadline_ns,
                seq,
                0,
                Some(id),
                true,
            );
            if already_reached {
                if !self.yield_unit(id) {
                    let _ = self.wake_unit(id);
                }
                return false;
            }
            self.park_unit(
                id,
                ParkReason::ClockTimer {
                    clock: SimClockId(0),
                    deadline_ns,
                },
            )
        } else {
            self.park_unit(id, ParkReason::LedgerWait)
        }
    }

    pub fn wake_unit(&mut self, id: SimUnitId) -> bool {
        let Some(entry) = self.units.get_mut(&id) else {
            return false;
        };
        if !matches!(entry.state, UnitSimState::Parked(_)) {
            return false;
        }
        self.world.clock.cancel_unit_park_timer(id);
        entry.state = UnitSimState::Runnable;
        self.ready_units.insert(id);
        true
    }

    pub fn finish_unit(&mut self, id: SimUnitId) -> bool {
        let Some(entry) = self.units.get_mut(&id) else {
            return false;
        };
        self.world.clock.cancel_unit_park_timer(id);
        self.ready_units.remove(&id);
        entry.state = UnitSimState::Done;
        if self.current_unit == Some(id) {
            self.current_unit = None;
        }
        true
    }

    pub fn enqueue_arrival(&mut self, lane: ArrivalLaneKey, tag: u64) -> SimEventSeq {
        let seq = self.alloc_event_seq();
        self.in_flight
            .enqueue(lane, seq, self.step_count, tag, None);
        seq
    }

    pub fn enqueue_sim_arrival(
        &mut self,
        lane: ArrivalLaneKey,
        arrival: SimArrival,
    ) -> SimEventSeq {
        let seq = self.alloc_event_seq();
        self.in_flight
            .enqueue(lane, seq, self.step_count, seq.0, Some(arrival));
        seq
    }

    pub fn pop_arrival(&mut self, lane: ArrivalLaneKey) -> Option<HeldArrival> {
        self.in_flight.pop_front(lane)
    }

    pub fn eligible_moves(&self) -> Vec<SimMove> {
        let mut moves = Vec::with_capacity(self.ready_units.len() + self.in_flight.lane_count());
        for &unit in &self.ready_units {
            moves.push(SimMove::RunUnit(unit));
        }
        for lane in self.in_flight.non_empty_lanes() {
            moves.push(SimMove::DeliverArrival(lane));
        }
        moves
    }

    pub fn has_other_eligible_moves(&self) -> bool {
        !self.in_flight.is_empty()
            || self
                .ready_units
                .iter()
                .any(|&u| Some(u) != self.current_unit)
    }

    pub fn pick_next_move(&mut self) -> Option<SimMove> {
        let eligible = self.eligible_moves();
        if eligible.is_empty() {
            return None;
        }
        let overdue = self
            .in_flight
            .overdue_lanes(self.step_count, self.chooser.max_arrival_deferral());
        let ctx = ChoiceContext {
            eligible_moves: &eligible,
            ready_unit_count: self.ready_units.len(),
            last_unit: self.last_unit,
            last_crossing: self.last_crossing,
            overdue_lanes: &overdue,
        };
        let greedy_ix = self
            .last_unit
            .and_then(|u| eligible.iter().position(|&m| m == SimMove::RunUnit(u)))
            .unwrap_or(0);
        let (ix, chosen) = self.chooser.pick(&ctx)?;
        let delta_ns = std::mem::take(&mut self.pending_delta_ns);
        if let Some(recorder) = self.recorder.as_mut() {
            recorder.record(
                self.step_count,
                ix,
                greedy_ix,
                eligible.len(),
                chosen,
                delta_ns,
            );
        }
        Some(chosen)
    }

    pub fn permute_simultaneous<T>(&mut self, items: &mut [T], at_world_ns: u64) {
        let len = items.len();
        if len <= 1 {
            return;
        }
        for i in 0..(len - 1) {
            let rem = len - i;
            let offset = self.chooser.pick_tie_break(rem);
            if let Some(recorder) = self.recorder.as_mut() {
                recorder.record_tie_break(self.step_count, offset, rem, at_world_ns);
            }
            items.swap(i, i + offset);
        }
    }

    /// Whole-world 4-phase quiescence advancement:
    /// 1. Eligible `ClockIdle` / `ClockIdleArmed` waiters (NO `T_world` advance).
    /// 2. Earliest future `T_next >= T_world` across auto-advancing clocks' monotonic
    ///    timers (`reach_i`), `step_at` jumps, and `WorldSim*` events, with Fisher-Yates
    ///    simultaneous-event tie-breaking.
    /// 3. Wall-clock-only auto-advance fallback (`wall_timers`).
    /// 4. Legacy `provide.next` server check or `SimDeadlock`.
    pub fn advance_quiescent(&mut self) -> QuiescenceStep {
        let woken_idle = self.world.clock.collect_eligible_idle_waiters();
        if !woken_idle.is_empty() {
            for w in &woken_idle {
                if let Some(unit) = w.unit {
                    let _ = self.wake_unit(unit);
                }
            }
            return QuiescenceStep::WokeIdle(woken_idle);
        }

        if let Some(t_next) = self.world.clock.earliest_world_event_time() {
            let mut due = self.world.clock.advance_and_collect_due(t_next);
            self.now_world_ns = self.world.clock.now_world_ns();
            self.permute_simultaneous(&mut due, self.now_world_ns);
            for ev in &due {
                if let Some(unit) = ev.target_unit() {
                    let _ = self.wake_unit(unit);
                }
            }
            return QuiescenceStep::AdvancedWorld {
                to_world_ns: self.now_world_ns,
                due,
            };
        }

        if let Some((to_wall_ms, mut due)) = self.world.clock.advance_wall_fallback() {
            self.permute_simultaneous(&mut due, self.now_world_ns);
            for ev in &due {
                if let Some(unit) = ev.unit {
                    let _ = self.wake_unit(unit);
                }
            }
            return QuiescenceStep::AdvancedWall { to_wall_ms, due };
        }

        QuiescenceStep::CheckLegacyServersOrDeadlock
    }

    pub fn live_unit_count(&self) -> usize {
        self.units
            .values()
            .filter(|entry| entry.state != UnitSimState::Done)
            .count()
    }

    pub fn draw_crossing_skew_target(&mut self) -> Option<u64> {
        if self.live_unit_count() <= 1 || self.profile.skew_mode == SkewMode::Off {
            return None;
        }
        let delta_ns = if let Some(explicit) = &self.explicit_skew {
            explicit.get(&self.step_count).copied().unwrap_or(0)
        } else {
            self.world.clock.draw_skew_delta_ns(self.profile.skew_mode)
        };
        self.pending_delta_ns = self.pending_delta_ns.saturating_add(delta_ns);
        if let Some(recorder) = self.recorder.as_mut()
            && delta_ns > 0
        {
            recorder.record_skew(self.step_count, delta_ns);
        }
        if delta_ns == 0 {
            return None;
        }
        Some(self.now_world_ns.saturating_add(delta_ns))
    }

    pub fn pop_next_crossed_events(&mut self, target_t: u64) -> Option<(u64, Vec<DueEvent>)> {
        let next_e = self.world.clock.earliest_world_event_time()?;
        if next_e > target_t {
            return None;
        }
        let mut due = self.world.clock.advance_and_collect_due(next_e);
        self.now_world_ns = self.world.clock.now_world_ns();
        self.permute_simultaneous(&mut due, self.now_world_ns);
        for ev in &due {
            if let Some(unit) = ev.target_unit() {
                let _ = self.wake_unit(unit);
            }
        }
        Some((self.now_world_ns, due))
    }

    pub fn advance_world_time_only(&mut self, target_t: u64) {
        if target_t > self.now_world_ns {
            self.world.clock.sync_all_to(target_t);
            self.now_world_ns = self.world.clock.now_world_ns();
        }
    }

    pub fn is_quiescent(&self) -> bool {
        self.ready_units.is_empty()
            && self.in_flight.is_empty()
            && self.world.immediate_wakes_empty()
    }

    pub fn has_live_units(&self) -> bool {
        self.units
            .values()
            .any(|entry| entry.state != UnitSimState::Done)
    }

    pub fn is_deadlocked(&self) -> bool {
        self.is_quiescent() && self.has_live_units()
    }

    pub fn live_unit_keys(&self) -> Vec<UnitKey> {
        self.units
            .values()
            .filter(|entry| entry.state != UnitSimState::Done)
            .filter_map(|entry| self.unit_to_key.get(&entry.id).copied())
            .collect()
    }

    pub fn build_deadlock(&self) -> SimDeadlock {
        SimDeadlock {
            root_seed: self.root_seed,
            profile: self.profile,
            now_world_ns: self.now_world_ns,
            step_count: self.step_count,
            live_units: self.live_unit_snapshot(),
        }
    }

    /// Quiescence that `awaiting_outside` Units' outside work can still end.
    pub fn build_outside_wait(&self, awaiting_outside: Vec<SimUnitId>) -> SimOutsideWait {
        SimOutsideWait {
            root_seed: self.root_seed,
            profile: self.profile,
            now_world_ns: self.now_world_ns,
            step_count: self.step_count,
            awaiting_outside,
            live_units: self.live_unit_snapshot(),
        }
    }

    fn live_unit_snapshot(&self) -> Vec<SimDeadlockUnit> {
        self.units
            .values()
            .filter(|entry| entry.state != UnitSimState::Done)
            .map(|entry| {
                let mut blocked_objects = Vec::new();
                if let Some(obj) = entry.blocked_object {
                    blocked_objects.push(obj);
                }
                if let UnitSimState::Parked(ParkReason::WorldProvider { obj, .. }) = entry.state
                    && !blocked_objects.contains(&obj)
                {
                    blocked_objects.push(obj);
                }
                SimDeadlockUnit {
                    id: entry.id,
                    state: entry.state,
                    crossings: entry.crossings,
                    last_crossing: entry.last_crossing,
                    blocked_objects,
                }
            })
            .collect()
    }

    pub fn clear_in_flight(&mut self) {
        self.in_flight.clear();
    }

    pub(crate) fn check_handover(&self) {
        self.world
            .handover
            .check(&self.world.net, &self.world.allowances);
    }

    pub fn record_crossing(&mut self, point: CrossingPoint) {
        self.check_handover();
        self.step_count += 1;
        self.last_crossing = Some(point);
        if let Some(id) = self.current_unit
            && let Some(entry) = self.units.get_mut(&id)
        {
            entry.crossings += 1;
            entry.last_crossing = Some(point);
            match point.phase {
                hirsel_rt_kernel::sim_hooks::CrossingPhase::Before => {
                    entry.blocked_object = point.object;
                }
                hirsel_rt_kernel::sim_hooks::CrossingPhase::After => {
                    if !matches!(
                        point.kind,
                        hirsel_rt_kernel::sim_hooks::CrossingKind::StepSlice
                    ) {
                        entry.blocked_object = None;
                    }
                }
            }
        }
        self.crossing_log.push(CrossingRecord {
            step: self.step_count,
            unit: self.current_unit,
            now_world_ns: self.now_world_ns,
            point,
        });
    }
}

#[inline]
fn key_raw(key: UnitKey) -> u64 {
    (u64::from(key.generation()) << 32) | u64::from(key.slot())
}

#[cfg(test)]
mod tests {
    use super::*;
    use hirsel_rt_kernel::sim_hooks::CrossingKind;

    #[test]
    fn eligible_moves_and_arrivals_follow_canonical_id_ordering() {
        let mut coord = SimCoordinator::new(7);
        let root = coord.register_unit();
        let worker_a = coord.register_unit();
        let worker_b = coord.register_unit();
        assert_eq!(
            (root, worker_a, worker_b),
            (SimUnitId(0), SimUnitId(1), SimUnitId(2))
        );

        let conn_a = coord.alloc_object_id();
        let conn_b = coord.alloc_object_id();
        assert_eq!((conn_a, conn_b), (SimObjectId(0), SimObjectId(1)));

        let lane_end = ArrivalLaneKey::HelperEnd {
            child: worker_b,
            parent: root,
        };
        let lane_conn_b = ArrivalLaneKey::ConnToOwner {
            conn: conn_b,
            owner: worker_a,
        };
        let lane_conn_a = ArrivalLaneKey::ConnToOwner {
            conn: conn_a,
            owner: root,
        };

        let s0 = coord.enqueue_arrival(lane_end, 99);
        let s1 = coord.enqueue_arrival(lane_conn_b, 10);
        let s2 = coord.enqueue_arrival(lane_conn_b, 20);
        let s3 = coord.enqueue_arrival(lane_conn_a, 1);
        assert_eq!(
            (s0, s1, s2, s3),
            (
                SimEventSeq(0),
                SimEventSeq(1),
                SimEventSeq(2),
                SimEventSeq(3)
            )
        );

        assert_eq!(
            coord.eligible_moves(),
            vec![
                SimMove::RunUnit(root),
                SimMove::RunUnit(worker_a),
                SimMove::RunUnit(worker_b),
                SimMove::DeliverArrival(lane_conn_a),
                SimMove::DeliverArrival(lane_conn_b),
                SimMove::DeliverArrival(lane_end),
            ]
        );

        assert_eq!(coord.pop_arrival(lane_conn_b).map(|a| a.tag), Some(10));
        assert_eq!(coord.pop_arrival(lane_conn_b).map(|a| a.tag), Some(20));
        assert!(coord.pop_arrival(lane_conn_b).is_none());
        assert!(!coord.in_flight.contains_lane(&lane_conn_b));
    }

    #[test]
    fn quiescence_and_deadlock_detect_mutually_parked_units() {
        let mut coord = SimCoordinator::new(99);
        let u0 = coord.register_unit();
        let u1 = coord.register_unit();
        assert!(!coord.is_quiescent());
        assert!(!coord.is_deadlocked());

        assert!(coord.mark_running(u0));
        coord.record_crossing(CrossingPoint::before(
            CrossingKind::ConnRecv(SimObjectId(0)),
            Some(SimObjectId(0)),
        ));
        assert!(coord.park_unit(u0, ParkReason::LedgerWait));
        assert!(coord.mark_running(u1));
        coord.record_crossing(CrossingPoint::before(
            CrossingKind::ConnRecv(SimObjectId(1)),
            Some(SimObjectId(1)),
        ));
        assert!(coord.park_unit(u1, ParkReason::LedgerWait));

        assert!(coord.is_quiescent());
        assert!(coord.has_live_units());
        assert!(coord.is_deadlocked());
        let dl = coord.build_deadlock();
        assert_eq!(dl.live_units.len(), 2);
        assert_eq!(dl.live_units[0].blocked_objects, vec![SimObjectId(0)]);
        assert_eq!(dl.live_units[1].blocked_objects, vec![SimObjectId(1)]);

        let lane = ArrivalLaneKey::HelperCancel { child: u1 };
        coord.enqueue_arrival(lane, 1);
        assert!(!coord.is_quiescent());
        assert!(!coord.is_deadlocked());

        assert!(coord.pop_arrival(lane).is_some());
        assert!(coord.wake_unit(u0));
        assert!(coord.wake_unit(u1));
        assert!(coord.finish_unit(u0));
        assert!(coord.finish_unit(u1));
        assert!(coord.is_quiescent());
        assert!(!coord.has_live_units());
        assert!(!coord.is_deadlocked());
    }
}
