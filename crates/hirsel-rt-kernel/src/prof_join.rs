//! Join markers of the profiling runtime. Bounded numeric IDs tie requests,
//! Units, batches, journal groups, syncs, durable prefixes and replies to the
//! stage intervals they own. IDs name entities and carry no payload.
pub use hirsel_observation_format::{
    Counter, Edge, Entity, MarkReason, Stage, UnitCause, UnitState,
};

use crate::prof::{Kind, append};

/// What a stage interval served: items, bytes and the outcome.
#[derive(Clone, Copy)]
pub struct Served {
    pub width: u64,
    pub bytes: u64,
    pub reason: MarkReason,
}

impl Served {
    pub const ONE: Self = Self {
        width: 1,
        bytes: 0,
        reason: MarkReason::None,
    };
}

/// A stage boundary of `(entity, id)`. A begin and the next end of the same
/// stage and entity form one interval, on any worker.
pub fn mark(stage: Stage, edge: Edge, (entity, id): (Entity, u64), served: Served) {
    append(
        Kind::Mark,
        &[
            stage as u64,
            edge as u64,
            entity as u64,
            id,
            served.width,
            served.bytes,
            served.reason as u64,
        ],
        &[],
    );
}

/// `member` belongs to `container`: a request to its batch, a batch to its
/// journal group, a group to the sync that made it durable.
pub fn link((member, id): (Entity, u64), (container, of): (Entity, u64)) {
    append(Kind::Link, &[member as u64, id, container as u64, of], &[]);
}

pub fn unit_state(unit: u64, state: UnitState, cause: UnitCause, pending: u64) {
    append(
        Kind::UnitState,
        &[unit, state as u64, cause as u64, pending],
        &[],
    );
}

pub fn count(counter: Counter, (entity, id): (Entity, u64), value: u64) {
    append(
        Kind::Counter,
        &[counter as u64, entity as u64, id, value],
        &[],
    );
}
