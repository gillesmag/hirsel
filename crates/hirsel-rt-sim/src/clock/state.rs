//! Per-clock state (`SimClockState`), piecewise-linear drift/pause/step math, and world-event types.
use hirsel_rt_kernel::{
    readiness::Readies,
    sim_hooks::{SimClockId, SimEventSeq, SimObjectId, SimUnitId},
};
use std::collections::BTreeMap;

pub const PPM: u64 = 1_000_000;
pub const MAX_RATE_PPM: i64 = 999_999;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ClockPause {
    pub start_ns: u64,
    pub end_ns: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ClockStep {
    pub at_ns: u64,
    pub by_ns: u64,
    pub seq: SimEventSeq,
    pub applied: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SimClockConfig {
    pub start_mono_ns: u64,
    pub start_wall_ms: u64,
    pub rate_ppm: i64,
    pub auto_advance: bool,
}

impl Default for SimClockConfig {
    fn default() -> Self {
        Self {
            start_mono_ns: 0,
            start_wall_ms: 0,
            rate_ppm: 0,
            auto_advance: true,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum EventDomain {
    ClockStep,
    ClockTimer,
    ChannelTimer,
    WorldNet,
    WorldUdp,
    WorldFs,
    WorldCustom,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct WorldEventKey {
    pub domain: EventDomain,
    pub object: SimObjectId,
    pub seq: SimEventSeq,
}

pub struct ScheduledWorldEvent {
    pub at_world_ns: u64,
    pub key: WorldEventKey,
    pub target_unit: Option<SimUnitId>,
    pub payload: Box<dyn FnOnce(u64) + Send>,
}

impl std::fmt::Debug for ScheduledWorldEvent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ScheduledWorldEvent")
            .field("at_world_ns", &self.at_world_ns)
            .field("key", &self.key)
            .field("target_unit", &self.target_unit)
            .finish()
    }
}

pub struct ImmediateWake {
    pub target_unit: Option<SimUnitId>,
    pub token: u64,
    pub payload: Option<Box<dyn FnOnce() + Send>>,
}

impl std::fmt::Debug for ImmediateWake {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ImmediateWake")
            .field("target_unit", &self.target_unit)
            .field("token", &self.token)
            .field("has_payload", &self.payload.is_some())
            .finish()
    }
}

pub struct ClockTimerEntry {
    pub clock: SimClockId,
    pub deadline_ns: u64,
    pub seq: SimEventSeq,
    pub token: u64,
    pub unit: Option<SimUnitId>,
    pub channel_readies: Option<Readies>,
    pub unit_park_timer: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WallTimerEntry {
    pub clock: SimClockId,
    pub deadline_ms: u64,
    pub seq: SimEventSeq,
    pub token: u64,
    pub unit: Option<SimUnitId>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ClockIdleWaiter {
    pub clock: SimClockId,
    pub unit: Option<SimUnitId>,
    pub seq: SimEventSeq,
    pub token: u64,
    pub armed_only: bool,
    pub woken: bool,
    pub answer: Option<u64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WokenIdleWaiter {
    pub clock: SimClockId,
    pub unit: Option<SimUnitId>,
    pub seq: SimEventSeq,
    pub token: u64,
    pub earliest_deadline: Option<u64>,
}

pub enum DueEvent {
    ClockStep {
        clock: SimClockId,
        seq: SimEventSeq,
    },
    ClockTimer {
        clock: SimClockId,
        token: u64,
        unit: Option<SimUnitId>,
        seq: SimEventSeq,
    },
    ChannelTimer {
        clock: SimClockId,
        readies: Readies,
        token: u64,
        unit: Option<SimUnitId>,
        seq: SimEventSeq,
    },
    WorldProvider(ScheduledWorldEvent),
}

impl DueEvent {
    pub fn key(&self) -> WorldEventKey {
        match self {
            Self::ClockStep { clock, seq } => WorldEventKey {
                domain: EventDomain::ClockStep,
                object: SimObjectId(clock.0),
                seq: *seq,
            },
            Self::ClockTimer { clock, seq, .. } => WorldEventKey {
                domain: EventDomain::ClockTimer,
                object: SimObjectId(clock.0),
                seq: *seq,
            },
            Self::ChannelTimer { clock, seq, .. } => WorldEventKey {
                domain: EventDomain::ChannelTimer,
                object: SimObjectId(clock.0),
                seq: *seq,
            },
            Self::WorldProvider(ev) => ev.key,
        }
    }

    pub fn target_unit(&self) -> Option<SimUnitId> {
        match self {
            Self::ClockStep { .. } => None,
            Self::ClockTimer { unit, .. } | Self::ChannelTimer { unit, .. } => *unit,
            Self::WorldProvider(ev) => ev.target_unit,
        }
    }
}

/// A jump due while paused lands at the first instant outside the pause.
pub fn jump_time(pauses: &[ClockPause], when: u64) -> u64 {
    let mut at = when;
    for p in pauses {
        if at < p.start_ns {
            break;
        }
        at = at.max(p.end_ns);
    }
    at
}

pub fn awake_ns(start_world_ns: u64, pauses: &[ClockPause], t: u64) -> u64 {
    let mut elapsed = t.saturating_sub(start_world_ns);
    for p in pauses {
        if t <= p.start_ns {
            break;
        }
        if p.end_ns <= start_world_ns {
            continue;
        }
        let lo = p.start_ns.max(start_world_ns);
        let hi = t.min(p.end_ns);
        if hi > lo {
            elapsed = elapsed.saturating_sub(hi - lo);
        }
    }
    elapsed
}

pub fn apply_drift(elapsed: u64, rate_ppm: i64) -> u64 {
    let rate = rate_ppm.unsigned_abs();
    let drift = (elapsed / PPM)
        .saturating_mul(rate)
        .saturating_add(((elapsed % PPM) * rate) / PPM);
    if rate_ppm >= 0 {
        elapsed.saturating_add(drift)
    } else {
        elapsed.saturating_sub(drift)
    }
}

pub struct SimClockState {
    pub id: SimClockId,
    pub start_world_ns: u64,
    pub start_mono_ns: u64,
    pub start_wall_ms: u64,
    pub rate_ppm: i64,
    pub pauses: Vec<ClockPause>,
    pub steps: Vec<ClockStep>,
    pub last_mono: u64,
    pub last_boot: u64,
    manual_mono_floor: u64,
    manual_boot_floor: u64,
    pub wall_ms: u64,
    pub wall_offset_ms: i64,
    pub auto_advance: bool,
    pub monotonic_timers: BTreeMap<(u64, SimEventSeq), ClockTimerEntry>,
    pub wall_timers: BTreeMap<(u64, SimEventSeq), WallTimerEntry>,
    pub idle_waiters: Vec<ClockIdleWaiter>,
    pub(super) woken_idle_answers: BTreeMap<u64, Option<u64>>,
}

impl SimClockState {
    pub fn new(id: SimClockId, start_world_ns: u64, config: SimClockConfig) -> Self {
        assert!(
            (-MAX_RATE_PPM..=MAX_RATE_PPM).contains(&config.rate_ppm),
            "SimClockState rate_ppm {} out of range (-1_000_000, 1_000_000)",
            config.rate_ppm
        );
        Self {
            id,
            start_world_ns,
            start_mono_ns: config.start_mono_ns,
            start_wall_ms: config.start_wall_ms,
            rate_ppm: config.rate_ppm,
            pauses: Vec::new(),
            steps: Vec::new(),
            last_mono: config.start_mono_ns,
            last_boot: config.start_mono_ns,
            manual_mono_floor: config.start_mono_ns,
            manual_boot_floor: config.start_mono_ns,
            wall_ms: config.start_wall_ms,
            wall_offset_ms: 0,
            auto_advance: config.auto_advance,
            monotonic_timers: BTreeMap::new(),
            wall_timers: BTreeMap::new(),
            idle_waiters: Vec::new(),
            woken_idle_answers: BTreeMap::new(),
        }
    }

    fn reading_at(&self, t_world: u64, elapsed: u64) -> u64 {
        let mut at = self
            .start_mono_ns
            .saturating_add(apply_drift(elapsed, self.rate_ppm));
        for step in &self.steps {
            if jump_time(&self.pauses, step.at_ns) <= t_world {
                at = at.saturating_add(step.by_ns);
            }
        }
        at
    }

    pub fn mono_at(&self, t_world: u64) -> u64 {
        if !self.auto_advance {
            return self.manual_mono_floor;
        }
        let awake = awake_ns(self.start_world_ns, &self.pauses, t_world);
        self.reading_at(t_world, awake).max(self.manual_mono_floor)
    }

    pub fn boot_at(&self, t_world: u64) -> u64 {
        if !self.auto_advance {
            return self.manual_boot_floor.max(self.manual_mono_floor);
        }
        let total = t_world.saturating_sub(self.start_world_ns);
        let mono = self.mono_at(t_world);
        self.reading_at(t_world, total)
            .max(self.manual_boot_floor)
            .max(mono)
    }

    pub fn reach(&self, deadline_ns: u64, now_world_ns: u64) -> Option<u64> {
        if self.mono_at(now_world_ns) >= deadline_ns {
            return Some(now_world_ns);
        }
        let mut hi = u64::MAX;
        if self.mono_at(hi) < deadline_ns {
            return None;
        }
        let mut lo = now_world_ns;
        while hi - lo > 1 {
            let mid = lo + (hi - lo) / 2;
            if self.mono_at(mid) >= deadline_ns {
                hi = mid;
            } else {
                lo = mid;
            }
        }
        Some(hi)
    }

    pub fn sync_to(&mut self, t_world: u64) {
        let mono = self.mono_at(t_world);
        let boot = self.boot_at(t_world);
        assert!(
            mono >= self.last_mono,
            "SimClockId({}) monotonic regression: {} < {} at T_world={}",
            self.id.0,
            mono,
            self.last_mono,
            t_world
        );
        assert!(
            boot >= self.last_boot,
            "SimClockId({}) boot regression: {} < {} at T_world={}",
            self.id.0,
            boot,
            self.last_boot,
            t_world
        );
        self.last_mono = mono;
        self.last_boot = boot;
    }

    pub fn next_monotonic_deadline(&self) -> Option<u64> {
        self.monotonic_timers
            .first_key_value()
            .map(|(&(deadline, _), _)| deadline)
    }

    pub fn next_wall_deadline(&self) -> Option<u64> {
        self.wall_timers
            .first_key_value()
            .map(|(&(deadline, _), _)| deadline)
    }

    pub fn next_step_world_time(&self, now_world_ns: u64) -> Option<u64> {
        self.steps
            .iter()
            .filter(|s| !s.applied)
            .map(|s| jump_time(&self.pauses, s.at_ns).max(now_world_ns))
            .min()
    }

    pub fn try_add_pause(&mut self, start_ns: u64, end_ns: u64, now_world_ns: u64) -> bool {
        if start_ns >= end_ns || start_ns < now_world_ns {
            return false;
        }
        let mut insert_at = 0usize;
        for p in &self.pauses {
            if p.start_ns >= end_ns {
                break;
            }
            if p.end_ns > start_ns {
                return false;
            }
            insert_at += 1;
        }
        self.pauses
            .insert(insert_at, ClockPause { start_ns, end_ns });
        true
    }

    pub fn add_pause(&mut self, start_ns: u64, end_ns: u64, now_world_ns: u64) {
        assert!(start_ns < end_ns, "clock pause must have start_ns < end_ns");
        assert!(
            start_ns >= now_world_ns,
            "clock pause [{start_ns}, {end_ns}) cannot begin before current T_world={now_world_ns}"
        );
        let mut insert_at = 0usize;
        for p in &self.pauses {
            if p.start_ns >= end_ns {
                break;
            }
            assert!(
                p.end_ns <= start_ns,
                "overlapping clock pauses: [{}, {}) and [{start_ns}, {end_ns})",
                p.start_ns,
                p.end_ns
            );
            insert_at += 1;
        }
        self.pauses
            .insert(insert_at, ClockPause { start_ns, end_ns });
    }

    pub fn add_step(&mut self, at_ns: u64, by_ns: u64, seq: SimEventSeq, now_world_ns: u64) {
        let jt = jump_time(&self.pauses, at_ns);
        let applied = jt <= now_world_ns;
        self.steps.push(ClockStep {
            at_ns,
            by_ns,
            seq,
            applied,
        });
        if applied {
            self.sync_to(now_world_ns);
        }
    }

    pub fn try_set_rate_ppm(&mut self, rate_ppm: i64, now_world_ns: u64) -> bool {
        if !(-MAX_RATE_PPM..=MAX_RATE_PPM).contains(&rate_ppm) {
            return false;
        }
        self.set_rate_ppm(rate_ppm, now_world_ns);
        true
    }

    /// Latches `manual_mono_floor` / `manual_boot_floor` at current readings so
    /// changing rate dynamically can never violate monotonicity.
    pub fn set_rate_ppm(&mut self, rate_ppm: i64, now_world_ns: u64) {
        assert!(
            (-MAX_RATE_PPM..=MAX_RATE_PPM).contains(&rate_ppm),
            "SimClockState rate_ppm {rate_ppm} out of range (-1_000_000, 1_000_000)"
        );
        self.sync_to(now_world_ns);
        self.manual_mono_floor = self.manual_mono_floor.max(self.last_mono);
        self.manual_boot_floor = self.manual_boot_floor.max(self.last_boot);
        self.rate_ppm = rate_ppm;
        self.sync_to(now_world_ns);
    }

    pub fn advance_manual(
        &mut self,
        mono_ns: u64,
        boot_ns: Option<u64>,
        now_world_ns: u64,
    ) -> Vec<DueEvent> {
        self.sync_to(now_world_ns);
        let before_mono = self.last_mono;
        let new_mono = before_mono.max(mono_ns);
        let new_boot = match boot_ns {
            Some(boot) => self.last_boot.max(boot).max(new_mono),
            None => self.last_boot.saturating_add(new_mono - before_mono),
        };
        self.manual_mono_floor = self.manual_mono_floor.max(new_mono);
        self.manual_boot_floor = self.manual_boot_floor.max(new_boot);
        self.sync_to(now_world_ns);
        self.drain_due_monotonic_timers()
    }

    pub fn set_wall(&mut self, wall_ms: u64) -> Vec<WallTimerEntry> {
        self.wall_ms = wall_ms;
        self.wall_offset_ms = (i128::from(wall_ms) - i128::from(self.start_wall_ms))
            .clamp(i128::from(i64::MIN), i128::from(i64::MAX)) as i64;
        self.drain_due_wall_timers()
    }

    pub(super) fn drain_due_monotonic_timers(&mut self) -> Vec<DueEvent> {
        let now = self.last_mono;
        let mut due = Vec::new();
        while let Some((&(deadline, _), _)) = self.monotonic_timers.first_key_value() {
            if deadline > now {
                break;
            }
            if let Some((_, entry)) = self.monotonic_timers.pop_first() {
                if let Some(readies) = entry.channel_readies {
                    due.push(DueEvent::ChannelTimer {
                        clock: entry.clock,
                        readies,
                        token: entry.token,
                        unit: entry.unit,
                        seq: entry.seq,
                    });
                } else {
                    due.push(DueEvent::ClockTimer {
                        clock: entry.clock,
                        token: entry.token,
                        unit: entry.unit,
                        seq: entry.seq,
                    });
                }
            }
        }
        due
    }

    fn drain_due_wall_timers(&mut self) -> Vec<WallTimerEntry> {
        let now = self.wall_ms;
        let mut due = Vec::new();
        while let Some((&(deadline, _), _)) = self.wall_timers.first_key_value() {
            if deadline > now {
                break;
            }
            if let Some((_, entry)) = self.wall_timers.pop_first() {
                due.push(entry);
            }
        }
        due
    }
}
