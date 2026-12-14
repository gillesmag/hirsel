//! Join markers of the profiling runtime. Bounded numeric IDs tie requests,
//! Units, batches, journal groups, syncs, durable prefixes and replies to the
//! stage intervals they own. IDs name entities and carry no payload.
pub use hirsel_observation_format::{
    Counter, Edge, Entity, MarkReason, Stage, UnitCause, UnitState,
};

#[cfg(feature = "prof")]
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
#[cfg(feature = "prof")]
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
#[cfg(feature = "prof")]
pub fn link((member, id): (Entity, u64), (container, of): (Entity, u64)) {
    append(Kind::Link, &[member as u64, id, container as u64, of], &[]);
}

#[cfg(feature = "prof")]
pub fn unit_state(unit: u64, state: UnitState, cause: UnitCause, pending: u64) {
    append(
        Kind::UnitState,
        &[unit, state as u64, cause as u64, pending],
        &[],
    );
}

#[cfg(feature = "prof")]
pub fn count(counter: Counter, (entity, id): (Entity, u64), value: u64) {
    append(
        Kind::Counter,
        &[counter as u64, entity as u64, id, value],
        &[],
    );
}

#[unsafe(no_mangle)]
pub extern "C" fn hirsel_core_prof_mark(
    stage: u64,
    edge: u64,
    entity_kind: u64,
    entity_id: u64,
    width: u64,
    bytes: u64,
    reason: u64,
) {
    #[cfg(feature = "prof")]
    if let (Some(stage), Some(edge), Some(entity), Some(reason)) = (
        Stage::from_wire(stage),
        Edge::from_wire(edge),
        Entity::from_wire(entity_kind),
        MarkReason::from_wire(reason),
    ) {
        mark(
            stage,
            edge,
            (entity, entity_id),
            Served {
                width,
                bytes,
                reason,
            },
        );
    }
    #[cfg(not(feature = "prof"))]
    let _ = (stage, edge, entity_kind, entity_id, width, bytes, reason);
}

#[unsafe(no_mangle)]
pub extern "C" fn hirsel_core_prof_link(
    member_kind: u64,
    member_id: u64,
    container_kind: u64,
    container_id: u64,
) {
    #[cfg(feature = "prof")]
    if let (Some(member), Some(container)) = (
        Entity::from_wire(member_kind),
        Entity::from_wire(container_kind),
    ) {
        link((member, member_id), (container, container_id));
    }
    #[cfg(not(feature = "prof"))]
    let _ = (member_kind, member_id, container_kind, container_id);
}

#[unsafe(no_mangle)]
pub extern "C" fn hirsel_core_prof_unit_state(unit: u64, state: u64, cause: u64, pending: u64) {
    #[cfg(feature = "prof")]
    if let (Some(state), Some(cause)) = (UnitState::from_wire(state), UnitCause::from_wire(cause)) {
        unit_state(unit, state, cause, pending);
    }
    #[cfg(not(feature = "prof"))]
    let _ = (unit, state, cause, pending);
}

#[unsafe(no_mangle)]
pub extern "C" fn hirsel_core_prof_count(
    counter: u64,
    entity_kind: u64,
    entity_id: u64,
    value: u64,
) {
    #[cfg(feature = "prof")]
    if let (Some(counter), Some(entity)) =
        (Counter::from_wire(counter), Entity::from_wire(entity_kind))
    {
        count(counter, (entity, entity_id), value);
    }
    #[cfg(not(feature = "prof"))]
    let _ = (counter, entity_kind, entity_id, value);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn c_abi_prof_join_markers_accept_valid_and_ignore_unknown_codes() {
        hirsel_core_prof_mark(
            Stage::Store as u64,
            Edge::Begin as u64,
            Entity::Group as u64,
            5,
            1,
            64,
            MarkReason::Commit as u64,
        );
        hirsel_core_prof_link(Entity::Request as u64, 1, Entity::Group as u64, 5);
        hirsel_core_prof_unit_state(7, UnitState::Running as u64, UnitCause::None as u64, 0);
        hirsel_core_prof_count(Counter::Syncs as u64, Entity::Sync as u64, 9, 1);
        // Out-of-vocabulary wire codes must be silently ignored rather than trapping.
        hirsel_core_prof_mark(999, 999, 999, 0, 0, 0, 999);
        hirsel_core_prof_link(999, 0, 999, 0);
        hirsel_core_prof_unit_state(0, 999, 999, 0);
        hirsel_core_prof_count(999, 999, 0, 0);
    }
}
