//! Seeded cross-Unit scheduler strategies (`Pct`, `Uniform`, `AdversarialDelay`, `Script`).
//!
//! Uses a BLAKE3 domain-separated `SplitMix64` stream (`"hirsel.sim-unit-sched.v1"`)
//! and enforces the `InFlightArrivals` liveness/progress guard:
//! - When `ready_units` is empty and `in_flight` is non-empty, the chooser MUST
//!   pick a `DeliverArrival` move.
//! - Under `Pct`, `Uniform`, and `AdversarialDelay`, arrivals waiting past the
//!   bounded deferral budget `max_arrival_deferral` are forced to deliver.
use crate::{
    arrivals::ArrivalLaneKey,
    coordinator::SimMove,
    profile::{DOMAIN_UNIT_SCHED, SimStrategy, derive_stream},
};
use hirsel_core_net::SplitMix64;
use hirsel_rt_kernel::sim_hooks::{CrossingKind, CrossingPoint, SimUnitId};
use std::collections::BTreeMap;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SimScript {
    Dense(Vec<u16>),
    /// Sparse preemption overrides keyed by decision step relative to the greedy baseline
    /// ("keep running `last_unit` if runnable, else canonical index `0`").
    Sparse {
        overrides: BTreeMap<u64, u16>,
    },
}

impl SimScript {
    pub fn dense(decisions: Vec<u16>) -> Self {
        Self::Dense(decisions)
    }

    pub fn sparse(overrides: BTreeMap<u64, u16>) -> Self {
        Self::Sparse { overrides }
    }
}

pub struct ChoiceContext<'a> {
    pub eligible_moves: &'a [SimMove],
    pub ready_unit_count: usize,
    pub last_unit: Option<SimUnitId>,
    pub last_crossing: Option<CrossingPoint>,
    pub overdue_lanes: &'a [ArrivalLaneKey],
}

enum ChooserState {
    Pct {
        depth: u8,
        rng: SplitMix64,
        priorities: BTreeMap<SimMove, (i32, u64)>,
        change_points: Vec<u64>,
        next_change_ix: usize,
        next_low_tier: i32,
        est_steps: u64,
        decision_step: u64,
    },
    Uniform {
        rng: SplitMix64,
    },
    AdversarialDelay {
        rng: SplitMix64,
    },
    Script {
        script: SimScript,
        cursor: u64,
        fallback_rng: SplitMix64,
    },
}

pub struct SimChooser {
    max_arrival_deferral: u32,
    state: ChooserState,
}

impl SimChooser {
    pub fn new(root_seed: u64, strategy: SimStrategy, max_arrival_deferral: u32) -> Self {
        let mut rng = derive_stream(DOMAIN_UNIT_SCHED, &[&root_seed.to_le_bytes()]);
        let state = match strategy {
            SimStrategy::Pct { depth } => {
                let depth = depth.max(1);
                let est_steps = 64u64;
                let mut change_points = Vec::with_capacity(usize::from(depth.saturating_sub(1)));
                for _ in 1..depth {
                    change_points.push(1 + rng.choose(est_steps as usize) as u64);
                }
                change_points.sort_unstable();
                ChooserState::Pct {
                    depth,
                    rng,
                    priorities: BTreeMap::new(),
                    change_points,
                    next_change_ix: 0,
                    next_low_tier: -1,
                    est_steps,
                    decision_step: 0,
                }
            }
            SimStrategy::Uniform => ChooserState::Uniform { rng },
            SimStrategy::AdversarialDelay => ChooserState::AdversarialDelay { rng },
        };
        Self {
            max_arrival_deferral,
            state,
        }
    }

    pub fn from_script(root_seed: u64, script: SimScript, max_arrival_deferral: u32) -> Self {
        let fallback_rng = derive_stream(DOMAIN_UNIT_SCHED, &[&root_seed.to_le_bytes()]);
        Self {
            max_arrival_deferral,
            state: ChooserState::Script {
                script,
                cursor: 0,
                fallback_rng,
            },
        }
    }

    pub fn max_arrival_deferral(&self) -> u32 {
        self.max_arrival_deferral
    }

    pub fn pick(&mut self, ctx: &ChoiceContext<'_>) -> Option<(usize, SimMove)> {
        let moves = ctx.eligible_moves;
        if moves.is_empty() {
            return None;
        }
        if moves.len() == 1 {
            self.advance_step_counter();
            return Some((0, moves[0]));
        }

        if let ChooserState::Script {
            script,
            cursor,
            fallback_rng,
        } = &mut self.state
        {
            let step = *cursor;
            *cursor += 1;
            let chosen_ix = match script {
                SimScript::Dense(decisions) => decisions
                    .get(step as usize)
                    .map(|&ix| (ix as usize).min(moves.len() - 1)),
                SimScript::Sparse { overrides } => {
                    if let Some(&override_ix) = overrides.get(&step) {
                        Some((override_ix as usize).min(moves.len() - 1))
                    } else {
                        let greedy = ctx
                            .last_unit
                            .and_then(|u| moves.iter().position(|&m| m == SimMove::RunUnit(u)))
                            .unwrap_or(0);
                        Some(greedy)
                    }
                }
            };
            if let Some(ix) = chosen_ix {
                return Some((ix, moves[ix]));
            }
            if let Some(overdue) = pick_overdue_uniform(moves, ctx.overdue_lanes, fallback_rng) {
                return Some(overdue);
            }
            let ix = fallback_rng.choose(moves.len());
            return Some((ix, moves[ix]));
        }

        // Liveness / progress guard:
        // 1. If `ready_unit_count == 0`, every entry in `moves` is `DeliverArrival`,
        //    so every branch below necessarily delivers an arrival.
        // 2. If any arrival lane has reached `max_arrival_deferral`, force delivery
        //    from the overdue set so valid programs never starve under deferral.
        if !ctx.overdue_lanes.is_empty() {
            let rng = match &mut self.state {
                ChooserState::Pct { rng, .. }
                | ChooserState::Uniform { rng }
                | ChooserState::AdversarialDelay { rng } => rng,
                ChooserState::Script { fallback_rng, .. } => fallback_rng,
            };
            if let Some(overdue) = pick_overdue_uniform(moves, ctx.overdue_lanes, rng) {
                self.advance_step_counter();
                return Some(overdue);
            }
        }

        match &mut self.state {
            ChooserState::Pct {
                depth,
                rng,
                priorities,
                change_points,
                next_change_ix,
                next_low_tier,
                est_steps,
                decision_step,
            } => {
                *decision_step += 1;
                if *decision_step > *est_steps && *depth > 1 {
                    let old_est = *est_steps;
                    *est_steps = est_steps.saturating_mul(2);
                    let span = (*est_steps - old_est).max(1) as usize;
                    let extra = old_est + 1 + rng.choose(span) as u64;
                    change_points.push(extra);
                    change_points.sort_unstable();
                }

                for &m in moves {
                    priorities
                        .entry(m)
                        .or_insert_with(|| (0, draw_priority(rng)));
                }

                while *next_change_ix < change_points.len()
                    && change_points[*next_change_ix] <= *decision_step
                {
                    *next_change_ix += 1;
                    if let Some(u) = ctx.last_unit {
                        let tier = *next_low_tier;
                        *next_low_tier -= 1;
                        let rand = draw_priority(rng);
                        priorities.insert(SimMove::RunUnit(u), (tier, rand));
                    }
                }

                let mut best_ix = 0usize;
                let mut best_prio = priorities[&moves[0]];
                for (ix, &m) in moves.iter().enumerate().skip(1) {
                    let prio = priorities[&m];
                    if prio > best_prio {
                        best_prio = prio;
                        best_ix = ix;
                    }
                }
                Some((best_ix, moves[best_ix]))
            }
            ChooserState::Uniform { rng } => {
                let ix = rng.choose(moves.len());
                Some((ix, moves[ix]))
            }
            ChooserState::AdversarialDelay { rng } => {
                let ready_units = ctx.ready_unit_count;
                if ready_units == 0 {
                    let ix = rng.choose(moves.len());
                    return Some((ix, moves[ix]));
                }
                let has_arrivals = moves.len() > ready_units;
                if has_arrivals && rng.choose(100) < 15 {
                    let arrival_ix = ready_units + rng.choose(moves.len() - ready_units);
                    return Some((arrival_ix, moves[arrival_ix]));
                }
                let switch_bias = ctx.last_crossing.is_some_and(|p| {
                    matches!(
                        p.kind,
                        CrossingKind::ConnSend(_)
                            | CrossingKind::ConnTrySend(_)
                            | CrossingKind::UnitCancel(_)
                            | CrossingKind::RegisterPublish(_)
                            | CrossingKind::RegisterLastRelease(_)
                            | CrossingKind::SharedLastRelease(_)
                            | CrossingKind::SpawnUnit(_)
                            | CrossingKind::ConnInboxDrop(_)
                            | CrossingKind::ConnClientDrop(_)
                    )
                });
                if switch_bias
                    && ready_units > 1
                    && let Some(last) = ctx.last_unit
                    && rng.choose(100) < 90
                {
                    let others: Vec<usize> = (0..ready_units)
                        .filter(|&ix| moves[ix] != SimMove::RunUnit(last))
                        .collect();
                    if !others.is_empty() {
                        let pick = others[rng.choose(others.len())];
                        return Some((pick, moves[pick]));
                    }
                }
                let ix = rng.choose(ready_units);
                Some((ix, moves[ix]))
            }
            ChooserState::Script { .. } => Some((0, moves[0])),
        }
    }

    /// Choose a seeded tie-break index in `0..len` for simultaneous-event
    /// Fisher-Yates permutations. Replays verbatim under `SimScript`.
    pub fn pick_tie_break(&mut self, len: usize) -> usize {
        if len <= 1 {
            return 0;
        }
        match &mut self.state {
            ChooserState::Pct {
                rng, decision_step, ..
            } => {
                *decision_step += 1;
                rng.choose(len)
            }
            ChooserState::Uniform { rng } | ChooserState::AdversarialDelay { rng } => {
                rng.choose(len)
            }
            ChooserState::Script {
                script,
                cursor,
                fallback_rng,
            } => {
                let step = *cursor;
                *cursor += 1;
                match script {
                    SimScript::Dense(decisions) => decisions.get(step as usize).map_or_else(
                        || fallback_rng.choose(len),
                        |&ix| (ix as usize).min(len - 1),
                    ),
                    SimScript::Sparse { overrides } => overrides
                        .get(&step)
                        .map_or(0, |&ix| (ix as usize).min(len - 1)),
                }
            }
        }
    }

    fn advance_step_counter(&mut self) {
        match &mut self.state {
            ChooserState::Pct { decision_step, .. } => *decision_step += 1,
            ChooserState::Script { cursor, .. } => *cursor += 1,
            ChooserState::Uniform { .. } | ChooserState::AdversarialDelay { .. } => {}
        }
    }
}

fn draw_priority(rng: &mut SplitMix64) -> u64 {
    let hi = rng.choose(1usize << 32) as u64;
    let lo = rng.choose(1usize << 32) as u64;
    (hi << 32) | lo
}

fn pick_overdue_uniform(
    moves: &[SimMove],
    overdue_lanes: &[ArrivalLaneKey],
    rng: &mut SplitMix64,
) -> Option<(usize, SimMove)> {
    let overdue_indices: Vec<usize> = moves
        .iter()
        .enumerate()
        .filter_map(|(ix, m)| match m {
            SimMove::DeliverArrival(lane) if overdue_lanes.contains(lane) => Some(ix),
            _ => None,
        })
        .collect();
    if overdue_indices.is_empty() {
        return None;
    }
    let ix = overdue_indices[rng.choose(overdue_indices.len())];
    Some((ix, moves[ix]))
}

#[cfg(test)]
mod tests {
    use super::*;
    use hirsel_rt_kernel::sim_hooks::{CrossingPhase, SimObjectId};

    #[test]
    fn all_strategies_are_deterministic_for_the_same_seed() {
        let u0 = SimMove::RunUnit(SimUnitId(0));
        let u1 = SimMove::RunUnit(SimUnitId(1));
        let a0 = SimMove::DeliverArrival(ArrivalLaneKey::ConnToOwner {
            conn: SimObjectId(0),
            owner: SimUnitId(1),
        });
        let moves = [u0, u1, a0];

        for strategy in [
            SimStrategy::Pct { depth: 3 },
            SimStrategy::Uniform,
            SimStrategy::AdversarialDelay,
        ] {
            let mut c1 = SimChooser::new(0x1234, strategy, 8);
            let mut c2 = SimChooser::new(0x1234, strategy, 8);
            let mut last = Some(SimUnitId(0));
            for step in 0..64 {
                let crossing = Some(CrossingPoint {
                    kind: if step % 3 == 0 {
                        CrossingKind::ConnSend(SimObjectId(0))
                    } else {
                        CrossingKind::StepSlice
                    },
                    object: Some(SimObjectId(0)),
                    phase: CrossingPhase::After,
                });
                let ctx = ChoiceContext {
                    eligible_moves: &moves,
                    ready_unit_count: 2,
                    last_unit: last,
                    last_crossing: crossing,
                    overdue_lanes: &[],
                };
                let p1 = c1.pick(&ctx);
                let p2 = c2.pick(&ctx);
                assert_eq!(p1, p2, "strategy {strategy:?} diverged at step {step}");
                if let Some((_, SimMove::RunUnit(u))) = p1 {
                    last = Some(u);
                }
            }
        }
    }

    #[test]
    fn liveness_guard_forces_overdue_arrival_and_handles_empty_ready_units() {
        let lane = ArrivalLaneKey::ConnToOwner {
            conn: SimObjectId(0),
            owner: SimUnitId(1),
        };
        let u0 = SimMove::RunUnit(SimUnitId(0));
        let deliver = SimMove::DeliverArrival(lane);

        for strategy in [
            SimStrategy::Pct { depth: 2 },
            SimStrategy::Uniform,
            SimStrategy::AdversarialDelay,
        ] {
            let mut chooser = SimChooser::new(77, strategy, 4);
            let ctx = ChoiceContext {
                eligible_moves: &[u0, deliver],
                ready_unit_count: 1,
                last_unit: Some(SimUnitId(0)),
                last_crossing: None,
                overdue_lanes: &[lane],
            };
            assert_eq!(chooser.pick(&ctx), Some((1, deliver)));
        }

        let lane2 = ArrivalLaneKey::HelperEnd {
            child: SimUnitId(1),
            parent: SimUnitId(0),
        };
        let mut chooser = SimChooser::new(77, SimStrategy::AdversarialDelay, 64);
        let ctx = ChoiceContext {
            eligible_moves: &[deliver, SimMove::DeliverArrival(lane2)],
            ready_unit_count: 0,
            last_unit: None,
            last_crossing: None,
            overdue_lanes: &[],
        };
        let (_, chosen) = chooser.pick(&ctx).expect("must choose an arrival");
        assert!(matches!(chosen, SimMove::DeliverArrival(_)));
    }

    #[test]
    fn script_replays_dense_and_sparse_overrides() {
        let u0 = SimMove::RunUnit(SimUnitId(0));
        let u1 = SimMove::RunUnit(SimUnitId(1));
        let moves = [u0, u1];

        let mut dense = SimChooser::from_script(1, SimScript::dense(vec![1, 0, 1]), 8);
        let ctx = ChoiceContext {
            eligible_moves: &moves,
            ready_unit_count: 2,
            last_unit: Some(SimUnitId(0)),
            last_crossing: None,
            overdue_lanes: &[],
        };
        assert_eq!(dense.pick(&ctx), Some((1, u1)));
        assert_eq!(dense.pick(&ctx), Some((0, u0)));
        assert_eq!(dense.pick(&ctx), Some((1, u1)));

        let mut overrides = BTreeMap::new();
        overrides.insert(1, 1);
        let mut sparse = SimChooser::from_script(1, SimScript::sparse(overrides), 8);
        assert_eq!(sparse.pick(&ctx), Some((0, u0)));
        assert_eq!(sparse.pick(&ctx), Some((1, u1)));
        let ctx_after = ChoiceContext {
            last_unit: Some(SimUnitId(1)),
            ..ctx
        };
        assert_eq!(sparse.pick(&ctx_after), Some((1, u1)));
    }
}
