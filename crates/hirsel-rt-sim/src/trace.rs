//! Compact schedule decision recording (`SimTraceRecorder`) and structured
//! whole-world quiescence diagnostics: a proven deadlock (`SimDeadlock`) or a
//! quiescence an outside wake can still end (`SimOutsideWait`).
use crate::{
    chooser::SimScript,
    coordinator::{CrossingRecord, SimMove, UnitSimState},
    profile::SimProfile,
};
use hirsel_core_ids::ContentHash;
use hirsel_rt_kernel::sim_hooks::{CrossingPoint, SimObjectId, SimUnitId};
use std::{collections::BTreeMap, fmt};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecordedChoice {
    Move(SimMove),
    TieBreak { at_world_ns: u64 },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SimDecision {
    pub step: u64,
    pub chosen_index: u16,
    pub eligible_count: u16,
    pub choice: RecordedChoice,
    pub delta_ns: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SimTraceRecorder {
    decisions: Vec<u16>,
    sparse_overrides: BTreeMap<u64, u16>,
    skew_events: BTreeMap<u64, u64>,
    events: Vec<SimDecision>,
    record_events: bool,
    last_unit: Option<SimUnitId>,
    preemptions: usize,
}

impl SimTraceRecorder {
    pub fn compact() -> Self {
        Self {
            decisions: Vec::new(),
            sparse_overrides: BTreeMap::new(),
            skew_events: BTreeMap::new(),
            events: Vec::new(),
            record_events: false,
            last_unit: None,
            preemptions: 0,
        }
    }

    pub fn verbose() -> Self {
        Self {
            decisions: Vec::new(),
            sparse_overrides: BTreeMap::new(),
            skew_events: BTreeMap::new(),
            events: Vec::new(),
            record_events: true,
            last_unit: None,
            preemptions: 0,
        }
    }

    pub fn record(
        &mut self,
        step: u64,
        chosen_index: usize,
        greedy_index: usize,
        eligible_count: usize,
        chosen_move: SimMove,
        delta_ns: u64,
    ) {
        let decision_cursor = self.decisions.len() as u64;
        let idx = u16::try_from(chosen_index).unwrap_or(u16::MAX);
        self.decisions.push(idx);
        if eligible_count > 1 && chosen_index != greedy_index {
            self.sparse_overrides.insert(decision_cursor, idx);
        }
        if let SimMove::RunUnit(u) = chosen_move {
            if self.last_unit.is_some_and(|prev| prev != u) {
                self.preemptions += 1;
            }
            self.last_unit = Some(u);
        }
        if self.record_events {
            self.events.push(SimDecision {
                step,
                chosen_index: idx,
                eligible_count: u16::try_from(eligible_count).unwrap_or(u16::MAX),
                choice: RecordedChoice::Move(chosen_move),
                delta_ns,
            });
        }
    }

    pub fn record_tie_break(
        &mut self,
        step: u64,
        chosen_index: usize,
        remaining_count: usize,
        at_world_ns: u64,
    ) {
        let decision_cursor = self.decisions.len() as u64;
        let idx = u16::try_from(chosen_index).unwrap_or(u16::MAX);
        self.decisions.push(idx);
        if remaining_count > 1 && chosen_index != 0 {
            self.sparse_overrides.insert(decision_cursor, idx);
        }
        if self.record_events {
            self.events.push(SimDecision {
                step,
                chosen_index: idx,
                eligible_count: u16::try_from(remaining_count).unwrap_or(u16::MAX),
                choice: RecordedChoice::TieBreak { at_world_ns },
                delta_ns: 0,
            });
        }
    }

    pub fn record_skew(&mut self, crossing_step: u64, delta_ns: u64) {
        if delta_ns > 0 {
            self.skew_events.insert(crossing_step, delta_ns);
        }
    }

    pub fn decisions(&self) -> &[u16] {
        &self.decisions
    }

    pub fn sparse_overrides(&self) -> &BTreeMap<u64, u16> {
        &self.sparse_overrides
    }

    pub fn skew_events(&self) -> &BTreeMap<u64, u64> {
        &self.skew_events
    }

    pub fn events(&self) -> &[SimDecision] {
        &self.events
    }

    pub fn preemption_count(&self) -> usize {
        self.preemptions
    }

    pub fn to_script(&self) -> SimScript {
        SimScript::dense(self.decisions.clone())
    }

    pub fn to_sparse_script(&self) -> SimScript {
        SimScript::sparse(self.sparse_overrides.clone())
    }

    pub fn trace_digest(&self, crossings: &[CrossingRecord]) -> ContentHash {
        let mut buf = Vec::with_capacity(self.decisions.len() * 2 + crossings.len() * 32);
        buf.extend_from_slice(&(self.decisions.len() as u64).to_le_bytes());
        for &d in &self.decisions {
            buf.extend_from_slice(&d.to_le_bytes());
        }
        buf.extend_from_slice(&(crossings.len() as u64).to_le_bytes());
        for c in crossings {
            buf.extend_from_slice(&c.step.to_le_bytes());
            buf.extend_from_slice(&c.unit.map_or(u64::MAX, |u| u.0).to_le_bytes());
            buf.extend_from_slice(&c.now_world_ns.to_le_bytes());
            buf.extend_from_slice(&c.point.object.map_or(u64::MAX, |o| o.0).to_le_bytes());
            buf.push(c.point.phase as u8);
            let (tag, id) = encode_crossing_kind(c.point.kind);
            buf.push(tag);
            buf.extend_from_slice(&id.to_le_bytes());
        }
        ContentHash::of_parts("hirsel.sim-trace.v1", [buf.as_slice()])
    }
}

fn encode_crossing_kind(kind: hirsel_rt_kernel::sim_hooks::CrossingKind) -> (u8, u64) {
    use hirsel_rt_kernel::sim_hooks::CrossingKind;
    match kind {
        CrossingKind::SpawnUnit(u) => (1, u.0),
        CrossingKind::UnitEnd(u) => (2, u.0),
        CrossingKind::UnitJoin(u) => (3, u.0),
        CrossingKind::UnitTryJoin(u) => (4, u.0),
        CrossingKind::UnitCancel(u) => (5, u.0),
        CrossingKind::ConnSend(o) => (6, o.0),
        CrossingKind::ConnTrySend(o) => (7, o.0),
        CrossingKind::ConnRecv(o) => (8, o.0),
        CrossingKind::ConnTryRecv(o) => (9, o.0),
        CrossingKind::ConnRecvUntil(o) => (10, o.0),
        CrossingKind::ConnInboxDrop(o) => (11, o.0),
        CrossingKind::ConnClientDrop(o) => (12, o.0),
        CrossingKind::RegisterPublish(o) => (13, o.0),
        CrossingKind::RegisterRead(o) => (14, o.0),
        CrossingKind::SharedLastRelease(o) => (15, o.0),
        CrossingKind::WorldProviderOp(k, o) => (16 + k as u8, o.0),
        CrossingKind::HandoverStep(step) => (34, step as u64),
        CrossingKind::StepSlice => (32, 0),
        CrossingKind::RegisterLastRelease(o) => (33, o.0),
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SimDeadlockUnit {
    pub id: SimUnitId,
    pub state: UnitSimState,
    pub crossings: u64,
    pub last_crossing: Option<CrossingPoint>,
    pub blocked_objects: Vec<SimObjectId>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SimDeadlock {
    pub root_seed: u64,
    pub profile: SimProfile,
    pub now_world_ns: u64,
    pub step_count: u64,
    pub live_units: Vec<SimDeadlockUnit>,
}

/// The simulator ran out of moves while live Units still held outside work
/// (host work begun with `tasks::Outside`). A host completion can still wake
/// them, so the run is incomplete evidence, never a proven deadlock.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SimOutsideWait {
    pub root_seed: u64,
    pub profile: SimProfile,
    pub now_world_ns: u64,
    pub step_count: u64,
    /// Live Units holding outside work, ascending.
    pub awaiting_outside: Vec<SimUnitId>,
    pub live_units: Vec<SimDeadlockUnit>,
}

impl fmt::Display for SimDeadlock {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(
            f,
            "SimDeadlock: whole-world quiescence with {} live Unit(s) [seed=0x{:016x} strategy={:?} skew={:?} T_world={}ns steps={}]",
            self.live_units.len(),
            self.root_seed,
            self.profile.strategy,
            self.profile.skew_mode,
            self.now_world_ns,
            self.step_count
        )?;
        write_live_units(f, &self.live_units)
    }
}

impl fmt::Display for SimOutsideWait {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "SimOutsideWait: no simulated moves left, deadlock unproven: outside work can still wake Unit("
        )?;
        for (i, id) in self.awaiting_outside.iter().enumerate() {
            if i > 0 {
                write!(f, ", ")?;
            }
            write!(f, "{}", id.0)?;
        }
        writeln!(
            f,
            ") [seed=0x{:016x} strategy={:?} skew={:?} T_world={}ns steps={}]",
            self.root_seed,
            self.profile.strategy,
            self.profile.skew_mode,
            self.now_world_ns,
            self.step_count
        )?;
        write_live_units(f, &self.live_units)
    }
}

fn write_live_units(f: &mut fmt::Formatter<'_>, live_units: &[SimDeadlockUnit]) -> fmt::Result {
    for u in live_units {
        write!(
            f,
            "  - Unit({}) state={:?} crossings={}",
            u.id.0, u.state, u.crossings
        )?;
        if !u.blocked_objects.is_empty() {
            write!(f, " blocked_objects=[")?;
            for (i, obj) in u.blocked_objects.iter().enumerate() {
                if i > 0 {
                    write!(f, ", ")?;
                }
                write!(f, "Obj({})", obj.0)?;
            }
            write!(f, "]")?;
        }
        if let Some(last) = u.last_crossing {
            write!(f, " last_crossing={:?}", last.kind)?;
        }
        writeln!(f)?;
    }
    Ok(())
}

impl std::error::Error for SimDeadlock {}
impl std::error::Error for SimOutsideWait {}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::coordinator::ParkReason;
    use hirsel_rt_kernel::sim_hooks::CrossingKind;

    #[test]
    fn deadlock_display_formats_all_live_units_and_metadata() {
        let deadlock = SimDeadlock {
            root_seed: 0x2a,
            profile: SimProfile::from_seed(0x2a),
            now_world_ns: 12_345,
            step_count: 9,
            live_units: vec![
                SimDeadlockUnit {
                    id: SimUnitId(0),
                    state: UnitSimState::Parked(ParkReason::LedgerWait),
                    crossings: 4,
                    last_crossing: Some(CrossingPoint::before(
                        CrossingKind::ConnRecv(SimObjectId(0)),
                        Some(SimObjectId(0)),
                    )),
                    blocked_objects: vec![SimObjectId(0)],
                },
                SimDeadlockUnit {
                    id: SimUnitId(1),
                    state: UnitSimState::Parked(ParkReason::LedgerWait),
                    crossings: 5,
                    last_crossing: Some(CrossingPoint::before(
                        CrossingKind::ConnRecv(SimObjectId(1)),
                        Some(SimObjectId(1)),
                    )),
                    blocked_objects: vec![SimObjectId(1)],
                },
            ],
        };

        let text = deadlock.to_string();
        assert!(text.contains("SimDeadlock:"));
        assert!(text.contains("seed=0x000000000000002a"));
        assert!(text.contains("T_world=12345ns"));
        assert!(text.contains("Unit(0)"));
        assert!(text.contains("Unit(1)"));
        assert!(text.contains("LedgerWait"));
        assert!(text.contains("Obj(0)"));
        assert!(text.contains("Obj(1)"));
    }
}
