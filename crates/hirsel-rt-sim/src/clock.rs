//! Unified virtual clock (`WorldSimClock`), two-layer time model, and crossing-point clock skew.
mod state;
pub use state::{
    ClockIdleWaiter, ClockPause, ClockStep, ClockTimerEntry, DueEvent, EventDomain, ImmediateWake,
    MAX_RATE_PPM, PPM, ScheduledWorldEvent, SimClockConfig, SimClockState, WallTimerEntry,
    WokenIdleWaiter, WorldEventKey, apply_drift, awake_ns, jump_time,
};

use crate::profile::{DOMAIN_CLOCK_SKEW, SkewMode, derive_stream};
use hirsel_core_net::SplitMix64;
use hirsel_rt_kernel::{
    readiness::Readies,
    sim_hooks::{SimClockId, SimEventSeq, SimUnitId},
};
use std::collections::{BTreeMap, VecDeque};

const NORMAL_JITTER_MAX_NS: u64 = 10_000; // 10 us
const STALL_MIN_NS: u64 = 100_000; // 100 us
const STALL_BOUNDED_MAX_NS: u64 = 5_000_000; // 5 ms
const STALL_ADVERSARIAL_MAX_NS: u64 = 50_000_000; // 50 ms

pub struct WorldSimClock {
    now_world_ns: u64,
    clocks: BTreeMap<SimClockId, SimClockState>,
    primary_claimed: bool,
    world_events: BTreeMap<(u64, WorldEventKey), ScheduledWorldEvent>,
    immediate_wakes: VecDeque<ImmediateWake>,
    telemetry_clock: Option<SimClockId>,
    telemetry_bound: bool,
    skew_rng: SplitMix64,
}

impl WorldSimClock {
    pub fn new(root_seed: u64) -> Self {
        let skew_rng = derive_stream(
            DOMAIN_CLOCK_SKEW,
            &[&root_seed.to_le_bytes(), &0u64.to_le_bytes()],
        );
        let mut clocks = BTreeMap::new();
        clocks.insert(
            SimClockId(0),
            SimClockState::new(SimClockId(0), 0, SimClockConfig::default()),
        );
        Self {
            now_world_ns: 0,
            clocks,
            primary_claimed: false,
            world_events: BTreeMap::new(),
            immediate_wakes: VecDeque::new(),
            telemetry_clock: None,
            telemetry_bound: false,
            skew_rng,
        }
    }

    pub fn now_world_ns(&self) -> u64 {
        self.now_world_ns
    }

    pub fn primary_id(&self) -> SimClockId {
        SimClockId(0)
    }

    pub fn primary_claimed(&self) -> bool {
        self.primary_claimed
    }

    pub fn clock(&self, id: SimClockId) -> Option<&SimClockState> {
        self.clocks.get(&id)
    }

    pub fn clock_mut(&mut self, id: SimClockId) -> Option<&mut SimClockState> {
        self.clocks.get_mut(&id)
    }

    pub fn insert_clock(&mut self, id: SimClockId, config: SimClockConfig) {
        if id == SimClockId(0) {
            self.primary_claimed = true;
        }
        let state = SimClockState::new(id, self.now_world_ns, config);
        self.clocks.insert(id, state);
    }

    pub fn configure_primary(&mut self, config: SimClockConfig) {
        self.primary_claimed = true;
        let state = SimClockState::new(SimClockId(0), self.now_world_ns, config);
        self.clocks.insert(SimClockId(0), state);
    }

    pub fn sync_all_to(&mut self, t_world: u64) {
        assert!(
            t_world >= self.now_world_ns,
            "T_world regressed: {t_world} < {}",
            self.now_world_ns
        );
        self.now_world_ns = t_world;
        for clock in self.clocks.values_mut() {
            clock.sync_to(t_world);
        }
    }

    pub fn mono_ns(&mut self, id: SimClockId) -> Option<u64> {
        let now = self.now_world_ns;
        let clock = self.clocks.get_mut(&id)?;
        clock.sync_to(now);
        Some(clock.last_mono)
    }

    pub fn boot_ns(&mut self, id: SimClockId) -> Option<u64> {
        let now = self.now_world_ns;
        let clock = self.clocks.get_mut(&id)?;
        clock.sync_to(now);
        Some(clock.last_boot)
    }

    pub fn wall_ms(&self, id: SimClockId) -> Option<u64> {
        self.clocks.get(&id).map(|c| c.wall_ms)
    }

    pub fn read_stamp_ns(&self, id: SimClockId, t_world: u64) -> u64 {
        let Some(c) = self.clocks.get(&id) else {
            return t_world;
        };
        let elapsed = c.mono_at(t_world).saturating_sub(c.start_mono_ns);
        c.wall_ms.saturating_mul(1_000_000).saturating_add(elapsed)
    }

    pub fn add_pause(&mut self, id: SimClockId, start_ns: u64, end_ns: u64) -> bool {
        let now = self.now_world_ns;
        let Some(clock) = self.clocks.get_mut(&id) else {
            return false;
        };
        clock.add_pause(start_ns, end_ns, now);
        true
    }

    pub fn try_add_pause(&mut self, id: SimClockId, start_ns: u64, end_ns: u64) -> bool {
        let now = self.now_world_ns;
        let Some(clock) = self.clocks.get_mut(&id) else {
            return false;
        };
        clock.try_add_pause(start_ns, end_ns, now)
    }

    pub fn add_step(&mut self, id: SimClockId, at_ns: u64, by_ns: u64, seq: SimEventSeq) -> bool {
        let now = self.now_world_ns;
        let Some(clock) = self.clocks.get_mut(&id) else {
            return false;
        };
        clock.add_step(at_ns, by_ns, seq, now);
        true
    }

    pub fn set_rate_ppm(&mut self, id: SimClockId, rate_ppm: i64) -> bool {
        let now = self.now_world_ns;
        let Some(clock) = self.clocks.get_mut(&id) else {
            return false;
        };
        clock.set_rate_ppm(rate_ppm, now);
        true
    }

    pub fn try_set_rate_ppm(&mut self, id: SimClockId, rate_ppm: i64) -> bool {
        let now = self.now_world_ns;
        let Some(clock) = self.clocks.get_mut(&id) else {
            return false;
        };
        clock.try_set_rate_ppm(rate_ppm, now)
    }

    pub fn advance_clock_to(
        &mut self,
        id: SimClockId,
        mono_ns: u64,
        boot_ns: Option<u64>,
    ) -> Vec<DueEvent> {
        let now = self.now_world_ns;
        let Some(clock) = self.clocks.get_mut(&id) else {
            return Vec::new();
        };
        clock.advance_manual(mono_ns, boot_ns, now)
    }

    pub fn set_wall_ms(&mut self, id: SimClockId, wall_ms: u64) -> Vec<WallTimerEntry> {
        let Some(clock) = self.clocks.get_mut(&id) else {
            return Vec::new();
        };
        clock.set_wall(wall_ms)
    }

    pub fn register_monotonic_timer(
        &mut self,
        id: SimClockId,
        deadline_ns: u64,
        seq: SimEventSeq,
        token: u64,
        unit: Option<SimUnitId>,
        unit_park_timer: bool,
    ) -> bool {
        let now = self.now_world_ns;
        let Some(clock) = self.clocks.get_mut(&id) else {
            return true;
        };
        clock.sync_to(now);
        if deadline_ns <= clock.last_mono {
            return true;
        }
        if token != 0 && clock.monotonic_timers.values().any(|e| e.token == token) {
            return false;
        }
        clock.monotonic_timers.insert(
            (deadline_ns, seq),
            ClockTimerEntry {
                clock: id,
                deadline_ns,
                seq,
                token,
                unit,
                channel_readies: None,
                unit_park_timer,
            },
        );
        false
    }

    pub fn register_channel_timer(
        &mut self,
        id: SimClockId,
        deadline_ns: u64,
        seq: SimEventSeq,
        observed: bool,
        readies: &Readies,
        token: u64,
        unit: Option<SimUnitId>,
    ) -> Option<((u64, u64), bool)> {
        let now = self.now_world_ns;
        let clock = self.clocks.get_mut(&id)?;
        clock.sync_to(now);
        let passed = deadline_ns <= clock.last_mono;
        if passed && !observed {
            return None;
        }
        let key = (deadline_ns, seq.0);
        if !passed {
            clock.monotonic_timers.insert(
                (deadline_ns, seq),
                ClockTimerEntry {
                    clock: id,
                    deadline_ns,
                    seq,
                    token,
                    unit,
                    channel_readies: Some(readies.clone()),
                    unit_park_timer: false,
                },
            );
        }
        Some((key, passed))
    }

    pub fn register_wall_timer(
        &mut self,
        id: SimClockId,
        deadline_ms: u64,
        seq: SimEventSeq,
        token: u64,
        unit: Option<SimUnitId>,
    ) -> bool {
        let Some(clock) = self.clocks.get_mut(&id) else {
            return true;
        };
        if deadline_ms <= clock.wall_ms {
            return true;
        }
        if token != 0 && clock.wall_timers.values().any(|e| e.token == token) {
            return false;
        }
        clock.wall_timers.insert(
            (deadline_ms, seq),
            WallTimerEntry {
                clock: id,
                deadline_ms,
                seq,
                token,
                unit,
            },
        );
        false
    }

    pub fn register_idle_waiter(
        &mut self,
        id: SimClockId,
        token: u64,
        armed_only: bool,
        unit: Option<SimUnitId>,
        seq: SimEventSeq,
    ) -> bool {
        let Some(clock) = self.clocks.get_mut(&id) else {
            return true;
        };
        if let Some(pos) = clock.idle_waiters.iter().position(|w| w.token == token) {
            if clock.idle_waiters[pos].woken {
                clock.idle_waiters.remove(pos);
                return true;
            }
            return false;
        }
        clock.idle_waiters.push(ClockIdleWaiter {
            clock: id,
            unit,
            seq,
            token,
            armed_only,
            woken: false,
            answer: None,
        });
        false
    }

    pub fn take_idle_answer(&mut self, id: SimClockId, token: u64) -> Option<u64> {
        let clock = self.clocks.get_mut(&id)?;
        if let Some(answer) = clock.woken_idle_answers.remove(&token) {
            return answer;
        }
        clock.next_monotonic_deadline()
    }

    pub fn cancel_wait(&mut self, id: SimClockId, token: u64) {
        let Some(clock) = self.clocks.get_mut(&id) else {
            return;
        };
        clock.monotonic_timers.retain(|_, e| e.token != token);
        clock.wall_timers.retain(|_, e| e.token != token);
        clock.idle_waiters.retain(|w| w.token != token);
        clock.woken_idle_answers.remove(&token);
    }

    pub fn cancel_unit_park_timer(&mut self, unit: SimUnitId) {
        for clock in self.clocks.values_mut() {
            clock
                .monotonic_timers
                .retain(|_, e| !(e.unit_park_timer && e.unit == Some(unit)));
        }
    }

    pub fn withdraw_clock(&mut self, id: SimClockId) -> Vec<DueEvent> {
        if self.telemetry_clock == Some(id) {
            self.telemetry_clock = None;
        }
        let Some(clock) = self.clocks.remove(&id) else {
            return Vec::new();
        };
        let mut wakes = Vec::new();
        for (_, entry) in clock.monotonic_timers {
            if let Some(readies) = entry.channel_readies {
                wakes.push(DueEvent::ChannelTimer {
                    clock: entry.clock,
                    readies,
                    token: entry.token,
                    unit: entry.unit,
                    seq: entry.seq,
                });
            } else {
                wakes.push(DueEvent::ClockTimer {
                    clock: entry.clock,
                    token: entry.token,
                    unit: entry.unit,
                    seq: entry.seq,
                });
            }
        }
        for (_, entry) in clock.wall_timers {
            wakes.push(DueEvent::ClockTimer {
                clock: entry.clock,
                token: entry.token,
                unit: entry.unit,
                seq: entry.seq,
            });
        }
        for waiter in clock.idle_waiters {
            wakes.push(DueEvent::ClockTimer {
                clock: waiter.clock,
                token: waiter.token,
                unit: waiter.unit,
                seq: waiter.seq,
            });
        }
        wakes
    }

    pub fn schedule_world_event(&mut self, event: ScheduledWorldEvent) {
        self.world_events
            .insert((event.at_world_ns, event.key), event);
    }

    pub fn cancel_world_event(&mut self, at_world_ns: u64, key: WorldEventKey) -> bool {
        self.world_events.remove(&(at_world_ns, key)).is_some()
    }

    pub fn push_immediate_wake(&mut self, wake: ImmediateWake) {
        self.immediate_wakes.push_back(wake);
    }

    pub fn drain_immediate_wakes(&mut self) -> Vec<ImmediateWake> {
        self.immediate_wakes.drain(..).collect()
    }

    pub fn immediate_wakes_empty(&self) -> bool {
        self.immediate_wakes.is_empty()
    }

    pub fn collect_eligible_idle_waiters(&mut self) -> Vec<WokenIdleWaiter> {
        let mut eligible: Vec<(SimClockId, Option<SimUnitId>, SimEventSeq, u64, Option<u64>)> =
            Vec::new();
        for (&clock_id, clock) in &mut self.clocks {
            let earliest = clock.next_monotonic_deadline();
            for waiter in &mut clock.idle_waiters {
                if waiter.woken {
                    continue;
                }
                if waiter.armed_only && earliest.is_none() {
                    continue;
                }
                waiter.woken = true;
                waiter.answer = earliest;
                clock.woken_idle_answers.insert(waiter.token, earliest);
                eligible.push((clock_id, waiter.unit, waiter.seq, waiter.token, earliest));
            }
        }
        eligible.sort_unstable_by_key(|&(clock, unit, seq, _, _)| (clock, unit, seq));
        eligible
            .into_iter()
            .map(
                |(clock, unit, seq, token, earliest_deadline)| WokenIdleWaiter {
                    clock,
                    unit,
                    seq,
                    token,
                    earliest_deadline,
                },
            )
            .collect()
    }

    pub fn earliest_world_event_time(&self) -> Option<u64> {
        let now = self.now_world_ns;
        let mut earliest: Option<u64> = None;
        for clock in self.clocks.values() {
            if clock.auto_advance
                && let Some(deadline) = clock.next_monotonic_deadline()
                && let Some(t_reach) = clock.reach(deadline, now)
            {
                earliest = Some(earliest.map_or(t_reach, |cur| cur.min(t_reach)));
            }
            if let Some(t_step) = clock.next_step_world_time(now) {
                earliest = Some(earliest.map_or(t_step, |cur| cur.min(t_step)));
            }
        }
        if let Some((&(at_world_ns, _), _)) = self.world_events.first_key_value() {
            let t_ev = at_world_ns.max(now);
            earliest = Some(earliest.map_or(t_ev, |cur| cur.min(t_ev)));
        }
        earliest
    }

    pub fn advance_and_collect_due(&mut self, target_t: u64) -> Vec<DueEvent> {
        self.sync_all_to(target_t);
        let mut due = Vec::new();
        for (&clock_id, clock) in &mut self.clocks {
            for step in &mut clock.steps {
                if !step.applied && jump_time(&clock.pauses, step.at_ns) <= target_t {
                    step.applied = true;
                    due.push(DueEvent::ClockStep {
                        clock: clock_id,
                        seq: step.seq,
                    });
                }
            }
            due.extend(clock.drain_due_monotonic_timers());
        }
        while let Some((&(at_world_ns, _), _)) = self.world_events.first_key_value() {
            if at_world_ns > target_t {
                break;
            }
            if let Some((_, event)) = self.world_events.pop_first() {
                due.push(DueEvent::WorldProvider(event));
            }
        }
        due.sort_by_key(DueEvent::key);
        due
    }

    /// Advances `wall_ms` on the earliest-target auto-advancing clock(s) without touching `mono_ns`, `boot_ns`, or `T_world`.
    pub fn advance_wall_fallback(&mut self) -> Option<(u64, Vec<WallTimerEntry>)> {
        let min_wall = self
            .clocks
            .values()
            .filter(|c| c.auto_advance)
            .filter_map(SimClockState::next_wall_deadline)
            .min()?;
        let mut due = Vec::new();
        for clock in self.clocks.values_mut() {
            if clock.auto_advance && clock.next_wall_deadline() == Some(min_wall) {
                let target = clock.wall_ms.max(min_wall);
                due.extend(clock.set_wall(target));
            }
        }
        due.sort_by_key(|e| (e.clock, e.deadline_ms, e.seq));
        Some((min_wall, due))
    }

    pub fn draw_skew_delta_ns(&mut self, mode: SkewMode) -> u64 {
        match mode {
            SkewMode::Off => 0,
            SkewMode::Bounded | SkewMode::Adversarial => {
                if self.skew_rng.choose(100) < 95 {
                    if self.skew_rng.choose(2) == 0 {
                        0
                    } else {
                        1 + self.skew_rng.choose(NORMAL_JITTER_MAX_NS as usize) as u64
                    }
                } else {
                    let max_stall = match mode {
                        SkewMode::Bounded => STALL_BOUNDED_MAX_NS,
                        SkewMode::Adversarial => STALL_ADVERSARIAL_MAX_NS,
                        SkewMode::Off => return 0,
                    };
                    let span = (max_stall - STALL_MIN_NS + 1) as usize;
                    STALL_MIN_NS + self.skew_rng.choose(span) as u64
                }
            }
        }
    }

    pub fn bind_telemetry(&mut self) {
        self.telemetry_bound = true;
    }

    pub fn bind_telemetry_clock_if_unset(&mut self, id: SimClockId) {
        if self.telemetry_clock.is_none() {
            self.telemetry_clock = Some(id);
        }
    }

    pub fn telemetry_stamp(&mut self) -> Option<u64> {
        if !self.telemetry_bound {
            return None;
        }
        let Some(clock_id) = self.telemetry_clock else {
            return Some(0);
        };
        Some(self.mono_ns(clock_id).unwrap_or(0))
    }
}

/// World-level simulated host state owned per simulated run (no process-wide globals).
pub struct SimWorld {
    pub clock: WorldSimClock,
    pub handover: crate::handover::SimHandoverBroker,
    pub net: crate::net::WorldSimNet,
    pub udp: crate::udp::WorldSimUdp,
    pub fs: crate::fs::WorldSimFs,
    pub allowances: crate::allowances::SimAllowances,
}

impl SimWorld {
    pub fn new(root_seed: u64) -> Self {
        Self {
            clock: WorldSimClock::new(root_seed),
            handover: Default::default(),
            net: crate::net::WorldSimNet::new(root_seed),
            udp: crate::udp::WorldSimUdp::new(root_seed),
            fs: crate::fs::WorldSimFs::new(root_seed),
            allowances: crate::allowances::SimAllowances::default(),
        }
    }

    pub fn immediate_wakes_empty(&self) -> bool {
        self.clock.immediate_wakes_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drifting_paused_and_stepped_clocks_preserve_strict_monotonicity_and_exact_reach() {
        let mut world = WorldSimClock::new(0x1234);

        let fast = SimClockId(1);
        let slow = SimClockId(2);
        let crawl = SimClockId(3);
        world.insert_clock(
            fast,
            SimClockConfig {
                start_mono_ns: 1_000,
                start_wall_ms: 1_700_000_000_000,
                rate_ppm: 500,
                auto_advance: true,
            },
        );
        world.insert_clock(
            slow,
            SimClockConfig {
                start_mono_ns: 500,
                start_wall_ms: 1_700_000_000_000,
                rate_ppm: -500,
                auto_advance: true,
            },
        );
        world.insert_clock(
            crawl,
            SimClockConfig {
                start_mono_ns: 0,
                start_wall_ms: 0,
                rate_ppm: -MAX_RATE_PPM,
                auto_advance: true,
            },
        );

        assert!(world.add_pause(fast, 200_000, 400_000));
        assert!(world.add_step(fast, 250_000, 50_000, SimEventSeq(1)));

        let fast_ref = world.clock(fast).expect("fast clock");
        assert_eq!(fast_ref.mono_at(100_000), 101_050);
        assert_eq!(fast_ref.reach(101_050, 0), Some(100_000));
        assert!(fast_ref.mono_at(99_999) < 101_050);

        assert_eq!(fast_ref.mono_at(399_999), 201_100);
        assert_eq!(fast_ref.mono_at(400_000), 251_100);
        assert_eq!(fast_ref.reach(220_000, 0), Some(400_000));
        assert_eq!(fast_ref.boot_at(399_999), 1_000 + 399_999 + 199);

        let slow_ref = world.clock(slow).expect("slow clock");
        assert_eq!(slow_ref.mono_at(999_999), 1_000_000);
        assert_eq!(slow_ref.mono_at(1_000_000), 1_000_000);
        assert_eq!(slow_ref.reach(1_000_000, 0), Some(999_999));
        assert!(slow_ref.mono_at(999_998) < 1_000_000);

        assert_eq!(slow_ref.reach(u64::MAX, 0), None);
        let crawl_ref = world.clock(crawl).expect("crawl clock");
        assert_eq!(crawl_ref.reach(u64::MAX, 0), None);

        let samples = [
            0u64, 1, 10, 99_999, 100_000, 199_999, 200_000, 250_000, 399_999, 400_000, 400_001,
            999_999, 1_000_000, 5_000_000,
        ];
        let mut prev_mono = [0u64; 4];
        let mut prev_boot = [0u64; 4];
        for t in samples {
            world.sync_all_to(t);
            for cid in 0..4u64 {
                let id = SimClockId(cid);
                let m = world.mono_ns(id).expect("clock mono");
                let b = world.boot_ns(id).expect("clock boot");
                assert!(
                    m >= prev_mono[cid as usize],
                    "mono regressed on clock {cid}"
                );
                assert!(
                    b >= prev_boot[cid as usize],
                    "boot regressed on clock {cid}"
                );
                assert!(b >= m, "boot must be >= mono on clock {cid}");
                prev_mono[cid as usize] = m;
                prev_boot[cid as usize] = b;
            }
        }

        let mono_before = world.mono_ns(fast).expect("mono");
        let boot_before = world.boot_ns(fast).expect("boot");
        let _ = world.set_wall_ms(fast, 1_600_000_000_000);
        assert_eq!(world.wall_ms(fast), Some(1_600_000_000_000));
        assert_eq!(world.mono_ns(fast), Some(mono_before));
        assert_eq!(world.boot_ns(fast), Some(boot_before));
    }

    #[test]
    fn skew_distribution_covers_zero_normal_and_rare_stalls_deterministically() {
        let mut a = WorldSimClock::new(0x5eed);
        let mut b = WorldSimClock::new(0x5eed);

        for mode in [SkewMode::Off, SkewMode::Bounded, SkewMode::Adversarial] {
            let mut zeros = 0u64;
            let mut normals = 0u64;
            let mut stalls = 0u64;
            for _ in 0..2_000 {
                let da = a.draw_skew_delta_ns(mode);
                let db = b.draw_skew_delta_ns(mode);
                assert_eq!(da, db, "skew draw must be deterministic per seed");
                match mode {
                    SkewMode::Off => assert_eq!(da, 0),
                    SkewMode::Bounded => {
                        assert!(da <= STALL_BOUNDED_MAX_NS);
                        if da == 0 {
                            zeros += 1;
                        } else if da <= NORMAL_JITTER_MAX_NS {
                            normals += 1;
                        } else {
                            assert!(da >= STALL_MIN_NS);
                            stalls += 1;
                        }
                    }
                    SkewMode::Adversarial => {
                        assert!(da <= STALL_ADVERSARIAL_MAX_NS);
                        if da == 0 {
                            zeros += 1;
                        } else if da <= NORMAL_JITTER_MAX_NS {
                            normals += 1;
                        } else {
                            assert!(da >= STALL_MIN_NS);
                            stalls += 1;
                        }
                    }
                }
            }
            if mode != SkewMode::Off {
                assert!(zeros > 0 && normals > 0 && stalls > 0, "mode={mode:?}");
            }
        }
    }
}
