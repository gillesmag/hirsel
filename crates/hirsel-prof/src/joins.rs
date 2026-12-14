//! Stage intervals, entity membership, Unit states and time, counters and drop gaps of
//! the profiling runtime, and the non-overlapping summaries derived from them.
use std::collections::{BTreeMap, BTreeSet, HashMap};

use hirsel_observation_format::{
    Counter, Edge, Entity, GapCause, Kind, MarkReason, Stage, UnitCause, UnitState,
};
use rusqlite::Connection;

use crate::profile::{Result, Timestamp, Unsigned};

type EntityKey = (Entity, u64);

pub(crate) enum JoinRecord {
    Mark {
        stage: Stage,
        edge: Edge,
        entity: EntityKey,
        width: u64,
        bytes: u64,
        reason: MarkReason,
    },
    Link {
        member: EntityKey,
        container: EntityKey,
    },
    UnitState {
        unit: u64,
        state: UnitState,
        cause: UnitCause,
        pending: u64,
    },
    UnitTime {
        unit: u64,
        state: UnitState,
        cause: UnitCause,
        ns: u64,
        entries: u64,
    },
    Counter {
        counter: Counter,
        entity: EntityKey,
        value: u64,
    },
    Gap {
        cause: GapCause,
        count: u64,
        first: u64,
        last: u64,
    },
}

fn code<T>(decode: fn(u64) -> Option<T>, value: u64, what: &str) -> Result<T> {
    decode(value).ok_or_else(|| format!("invalid observed {what} {value}").into())
}

fn entity(kind: u64, id: u64) -> Result<EntityKey> {
    Ok((code(Entity::from_wire, kind, "entity")?, id))
}

impl JoinRecord {
    pub(crate) fn decode(kind: Kind, words: &[u64]) -> Result<Option<Self>> {
        Ok(Some(match (kind, words) {
            (Kind::Mark, &[stage, edge, kind, id, width, bytes, reason]) => Self::Mark {
                stage: code(Stage::from_wire, stage, "stage")?,
                edge: code(Edge::from_wire, edge, "stage edge")?,
                entity: entity(kind, id)?,
                width,
                bytes,
                reason: code(MarkReason::from_wire, reason, "stage reason")?,
            },
            (Kind::Link, &[member, id, container, of]) => Self::Link {
                member: entity(member, id)?,
                container: entity(container, of)?,
            },
            (Kind::UnitState, &[unit, state, cause, pending]) => Self::UnitState {
                unit,
                state: code(UnitState::from_wire, state, "unit state")?,
                cause: code(UnitCause::from_wire, cause, "unit cause")?,
                pending,
            },
            (Kind::UnitTime, &[unit, state, cause, ns, entries]) => Self::UnitTime {
                unit,
                state: code(UnitState::from_wire, state, "unit state").and_then(
                    |state| match state {
                        UnitState::Idle => Err("invalid observed unit time state idle".into()),
                        state => Ok(state),
                    },
                )?,
                cause: code(UnitCause::from_wire, cause, "unit cause")?,
                ns,
                entries,
            },
            (Kind::Counter, &[counter, kind, id, value]) => Self::Counter {
                counter: code(Counter::from_wire, counter, "counter")?,
                entity: entity(kind, id)?,
                value,
            },
            (Kind::Gap, &[cause, count, first, last]) => Self::Gap {
                cause: code(GapCause::from_wire, cause, "gap cause")?,
                count,
                first,
                last,
            },
            (
                Kind::Mark
                | Kind::Link
                | Kind::UnitState
                | Kind::Counter
                | Kind::Gap
                | Kind::UnitTime,
                _,
            ) => {
                return Err(format!(
                    "invalid runtime observation payload for kind {}",
                    kind as u16
                )
                .into());
            }
            _ => return Ok(None),
        }))
    }
}

struct Interval {
    id: i64,
    stage: Stage,
    entity: EntityKey,
    start: u64,
    end: u64,
    width: u64,
    bytes: u64,
}

#[derive(Default)]
pub(crate) struct Joins {
    open: HashMap<(Stage, EntityKey), (i64, u64)>,
    units: HashMap<u64, (i64, u64)>,
    /// The latest cumulative total per unit, state and cause: ts, tid, ns
    /// and entries.
    unit_times: BTreeMap<(u64, UnitState, UnitCause), (u64, u32, u64, u64)>,
    /// Windows in which a writer lost records.
    lost: Vec<(u64, u64)>,
    intervals: Vec<Interval>,
    links: BTreeSet<(EntityKey, EntityKey)>,
}

fn reason(reason: MarkReason) -> Option<&'static str> {
    (reason != MarkReason::None).then(|| reason.name())
}

impl Joins {
    pub(crate) fn record(
        &mut self,
        db: &Connection,
        ts: u64,
        tid: u32,
        record: &JoinRecord,
    ) -> Result<()> {
        let time = Timestamp(ts);
        match *record {
            JoinRecord::Mark {
                stage,
                edge,
                entity: key @ (kind, id),
                width,
                bytes,
                reason: why,
            } => {
                let insert = |begin: Option<u32>,
                              end: Option<u32>,
                              start: Option<Timestamp>,
                              stop: Option<Timestamp>,
                              boundary: Option<&str>| {
                    db.execute(
                        "INSERT INTO stage_interval(stage,entity_kind,entity_id,begin_tid,end_tid,
                             start_ns,end_ns,duration_ns,width,bytes,reason,boundary)
                         VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12)",
                        rusqlite::params![
                            stage.name(),
                            kind.name(),
                            Unsigned(id),
                            begin,
                            end,
                            start,
                            stop,
                            (start.is_some() && stop.is_some()).then_some(Unsigned(0)),
                            Unsigned(width),
                            Unsigned(bytes),
                            reason(why),
                            boundary
                        ],
                    )
                    .map(|_| db.last_insert_rowid())
                };
                match edge {
                    Edge::Point => {
                        let id = insert(Some(tid), Some(tid), Some(time), Some(time), None)?;
                        self.intervals.push(Interval {
                            id,
                            stage,
                            entity: key,
                            start: ts,
                            end: ts,
                            width,
                            bytes,
                        });
                    }
                    Edge::Begin => {
                        if let Some((previous, _)) = self.open.remove(&(stage, key)) {
                            db.execute(
                                "UPDATE stage_interval SET boundary='reopened' WHERE id=?1",
                                [previous],
                            )?;
                        }
                        let id = insert(Some(tid), None, Some(time), None, Some("open"))?;
                        self.open.insert((stage, key), (id, ts));
                    }
                    Edge::End => match self.open.remove(&(stage, key)) {
                        Some((id, start)) => {
                            db.execute(
                                "UPDATE stage_interval SET end_tid=?2,end_ns=?3,duration_ns=?4,width=?5,
                                     bytes=?6,reason=?7,boundary=NULL WHERE id=?1",
                                rusqlite::params![
                                    id,
                                    tid,
                                    time,
                                    Unsigned(ts - start),
                                    Unsigned(width),
                                    Unsigned(bytes),
                                    reason(why)
                                ],
                            )?;
                            self.intervals.push(Interval {
                                id,
                                stage,
                                entity: key,
                                start,
                                end: ts,
                                width,
                                bytes,
                            });
                        }
                        None => {
                            insert(None, Some(tid), None, Some(time), Some("missing_begin"))?;
                        }
                    },
                }
            }
            JoinRecord::Link { member, container } => {
                if self.links.insert((member, container)) {
                    db.execute(
                        "INSERT INTO entity_link(member_kind,member_id,container_kind,container_id,ts_ns)
                         VALUES (?1,?2,?3,?4,?5)",
                        (
                            member.0.name(),
                            Unsigned(member.1),
                            container.0.name(),
                            Unsigned(container.1),
                            time,
                        ),
                    )?;
                }
            }
            JoinRecord::UnitState {
                unit,
                state,
                cause,
                pending,
            } => {
                if let Some((previous, start)) = self.units.remove(&unit) {
                    db.execute(
                        "UPDATE unit_state_slice SET end_ns=?2,duration_ns=?3 WHERE id=?1",
                        (previous, time, Unsigned(ts - start)),
                    )?;
                }
                if state != UnitState::Ended {
                    db.execute(
                        "INSERT INTO unit_state_slice(unit_id,tid,state,cause,pending,start_ns)
                         VALUES (?1,?2,?3,?4,?5,?6)",
                        (
                            Unsigned(unit),
                            tid,
                            state.name(),
                            (cause != UnitCause::None).then(|| cause.name()),
                            Unsigned(pending),
                            time,
                        ),
                    )?;
                    self.units.insert(unit, (db.last_insert_rowid(), ts));
                }
            }
            JoinRecord::UnitTime {
                unit,
                state,
                cause,
                ns,
                entries,
            } => {
                self.unit_times
                    .insert((unit, state, cause), (ts, tid, ns, entries));
            }
            JoinRecord::Counter {
                counter,
                entity: (kind, id),
                value,
            } => {
                db.execute(
                    "INSERT INTO runtime_counter(tid,ts_ns,counter,entity_kind,entity_id,value)
                     VALUES (?1,?2,?3,?4,?5,?6)",
                    (
                        tid,
                        time,
                        counter.name(),
                        kind.name(),
                        Unsigned(id),
                        Unsigned(value),
                    ),
                )?;
            }
            JoinRecord::Gap {
                cause,
                count,
                first,
                last,
            } => {
                if cause == GapCause::Lost {
                    self.lost.push((first, last));
                }
                db.execute(
                    "INSERT INTO runtime_gap(tid,cause,count,first_ns,last_ns) VALUES (?1,?2,?3,?4,?5)",
                    (
                        tid,
                        cause.name(),
                        Unsigned(count),
                        Timestamp(first),
                        Timestamp(last),
                    ),
                )?;
            }
        }
        Ok(())
    }

    /// Busy time per stage as the union of its closed intervals, and each
    /// request's lifetime split among the intervals of the entities it joins.
    pub(crate) fn finish(mut self, db: &Connection) -> Result<()> {
        for (&(unit, state, cause), &(ts, tid, ns, entries)) in &self.unit_times {
            db.execute(
                "INSERT INTO unit_time(unit_id,state,cause,ns,entries,tid,ts_ns)
                 VALUES (?1,?2,?3,?4,?5,?6,?7)",
                rusqlite::params![
                    Unsigned(unit),
                    state.name(),
                    (cause != UnitCause::None).then(|| cause.name()),
                    Unsigned(ns),
                    Unsigned(entries),
                    tid,
                    Timestamp(ts)
                ],
            )?;
        }
        // An interval spanning lost records may pair edges of different
        // intervals: its duration is unknown.
        let lost = std::mem::take(&mut self.lost);
        if !lost.is_empty() {
            let mut gap_update = db
                .prepare("UPDATE stage_interval SET duration_ns=NULL,boundary='gap' WHERE id=?1")?;
            let mut write = 0;
            for read in 0..self.intervals.len() {
                let interval = &self.intervals[read];
                let overlaps = interval.start < interval.end
                    && lost
                        .iter()
                        .any(|&(first, last)| interval.start <= last && first <= interval.end);
                if overlaps {
                    gap_update.execute([interval.id])?;
                } else {
                    if write != read {
                        self.intervals.swap(write, read);
                    }
                    write += 1;
                }
            }
            self.intervals.truncate(write);
        }
        let mut by_stage: BTreeMap<u64, Vec<&Interval>> = BTreeMap::new();
        for interval in &self.intervals {
            by_stage
                .entry(interval.stage as u64)
                .or_default()
                .push(interval);
        }
        let mut window: Option<(u64, u64)> = None;
        for intervals in by_stage.values() {
            let stage = intervals[0].stage;
            let mut spans: Vec<(u64, u64)> = intervals.iter().map(|i| (i.start, i.end)).collect();
            spans.sort_unstable();
            let mut busy = 0u64;
            let mut current: Option<(u64, u64)> = None;
            for (start, end) in spans {
                window = Some(window.map_or((start, end), |(lo, hi)| (lo.min(start), hi.max(end))));
                match &mut current {
                    Some((_, hi)) if start <= *hi => *hi = (*hi).max(end),
                    _ => {
                        if let Some((lo, hi)) = current.replace((start, end)) {
                            busy += hi - lo;
                        }
                    }
                }
            }
            if let Some((lo, hi)) = current {
                busy += hi - lo;
            }
            let items = intervals.iter().map(|i| i.width).sum::<u64>();
            let bytes = intervals.iter().map(|i| i.bytes).sum::<u64>();
            db.execute(
                "INSERT INTO stage_busy(stage,busy_ns,intervals,items,bytes) VALUES (?1,?2,?3,?4,?5)",
                (stage.name(), Unsigned(busy), intervals.len() as i64, Unsigned(items), Unsigned(bytes)),
            )?;
        }
        db.execute(
            "INSERT INTO run_meta VALUES ('join_window_ns', ?1)",
            [Unsigned(window.map_or(0, |(lo, hi)| hi - lo))],
        )?;
        self.request_spans(db)
    }

    fn request_spans(&self, db: &Connection) -> Result<()> {
        if !self
            .intervals
            .iter()
            .any(|i| i.stage == Stage::Request && i.entity.0 == Entity::Request)
        {
            return Ok(());
        }
        let mut containers: HashMap<EntityKey, Vec<EntityKey>> = HashMap::new();
        let mut members: HashMap<EntityKey, Vec<EntityKey>> = HashMap::new();
        for &(member, container) in &self.links {
            containers.entry(member).or_default().push(container);
            members.entry(container).or_default().push(member);
        }
        let mut owned: HashMap<EntityKey, Vec<&Interval>> = HashMap::new();
        for interval in &self.intervals {
            owned.entry(interval.entity).or_default().push(interval);
        }
        let mut insert = db.prepare(
            "INSERT INTO request_stage_span(request_id,stage,interval_id,start_ns,end_ns,duration_ns)
             VALUES (?1,?2,?3,?4,?5,?6)",
        )?;
        for request in self
            .intervals
            .iter()
            .filter(|i| i.stage == Stage::Request && i.entity.0 == Entity::Request)
        {
            let root = request.entity;
            let mut related = vec![root];
            related.extend(members.get(&root).into_iter().flatten().copied());
            let mut index = 0;
            while index < related.len() {
                for &container in containers.get(&related[index]).into_iter().flatten() {
                    if !related.contains(&container) {
                        related.push(container);
                    }
                }
                index += 1;
            }
            let (lo, hi) = (request.start, request.end);
            let covering: Vec<&Interval> = related
                .iter()
                .flat_map(|key| owned.get(key).into_iter().flatten().copied())
                .filter(|i| i.id != request.id && i.start < hi && i.end > lo)
                .collect();
            let mut points: Vec<u64> = covering
                .iter()
                .flat_map(|i| [i.start.max(lo), i.end.min(hi)])
                .chain([lo, hi])
                .collect();
            points.sort_unstable();
            points.dedup();
            let mut spans: Vec<(Option<&Interval>, u64, u64)> = Vec::new();
            for pair in points.windows(2) {
                let (start, end) = (pair[0], pair[1]);
                let owner = covering
                    .iter()
                    .filter(|i| i.start <= start && end <= i.end)
                    .max_by_key(|i| (i.start, std::cmp::Reverse(i.end), i.id))
                    .copied();
                match spans.last_mut() {
                    Some((last, _, stop)) if last.map(|i| i.id) == owner.map(|i| i.id) => {
                        *stop = end
                    }
                    _ => spans.push((owner, start, end)),
                }
            }
            for (owner, start, end) in spans {
                insert.execute(rusqlite::params![
                    Unsigned(root.1),
                    owner.map_or("unattributed", |i| i.stage.name()),
                    owner.map(|i| i.id),
                    Timestamp(start),
                    Timestamp(end),
                    Unsigned(end - start)
                ])?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
#[path = "joins_tests.rs"]
mod tests;
