//! The previous resident build's release units and canonical recipe groups.

use crate::instances::{Adapter, CodeSignatures, InstanceBody, InstanceSet};
use hirsel_core_ids::ContentHash;
use hirsel_core_ir::release_recipe::{BodyRef, InlineGroup};
use hirsel_core_ir::{Identity, address::GroupPlan};
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

/// What one entry's last local publication prepared, so the next one
/// prepares only the units an edit touched. Each table holds one build's
/// closure: a build replaces its rows and group classes with its own, and a
/// changed package image starts the rows again.
#[derive(Default)]
pub(crate) struct ReleaseTable {
    /// The package image the rows were prepared over.
    pub(super) image: Option<ContentHash>,
    pub(super) rows: HashMap<Identity, UnitRow>,
    /// Each group frame's class: its inline row, or none for a group object.
    pub(super) classes: HashMap<ContentHash, Option<InlineGroup>>,
    pub(super) groups: Option<Groups>,
}

/// A release unit's inputs and what its preparation made. These are the
/// inputs of its memo key (`memo_key`): the instance's definition record,
/// body, function and value hashes, and the files its anchored items are in.
/// Equal inputs make an equal annex, as sites resolve by file path and offset.
pub(super) struct UnitRow {
    /// None for a glue instance, which has no published definition.
    pub(super) record: Option<ContentHash>,
    pub(super) body: ContentHash,
    pub(super) function: hirsel_core_ir::FuncId,
    pub(super) values: crate::instances::Bindings,
    pub(super) value_hashes: Vec<ContentHash>,
    /// Each file its anchored items are in: path, digest, and whether the
    /// request supplied it (else the package image did).
    pub(super) files: Vec<(Arc<str>, ContentHash, bool)>,
    pub(super) memo: ContentHash,
    /// Its body and encoded annex, unless its unit came from the unit index.
    pub(super) made: Option<Made>,
}

/// A prepared unit's code and encoded annex. No decoded annex is kept: a
/// build that keeps units takes a kept unit from the unit index instead.
pub(super) struct Made {
    pub(super) code: BodyRef,
    pub(super) bytes: Arc<[u8]>,
}

impl UnitRow {
    /// Whether `instance` has this row's inputs, with `request` the digest of
    /// each file the request supplies. An image file's digest is the image's,
    /// which the table names.
    pub(super) fn holds(
        &self,
        instance: &InstanceBody,
        request: &BTreeMap<&str, ContentHash>,
    ) -> bool {
        // An unframed definition has no record yet to compare.
        self.record != Some(ContentHash::default())
            && record(instance) == self.record
            && instance.body == self.body
            && instance.function == self.function
            && instance.values == self.values
            && instance.signatures.values == self.value_hashes
            && self
                .files
                .iter()
                .all(|(path, digest, requested)| match request.get(&**path) {
                    Some(now) => now == digest,
                    None => !requested,
                })
    }
}

pub(crate) struct Groups {
    instances: Vec<Identity>,
    rows: Vec<Row>,
    foreign: BTreeMap<Identity, ContentHash>,
    pub(super) plan: GroupPlan,
}

struct Row {
    record: Option<ContentHash>,
    slots: Arc<[Identity]>,
    signatures: Arc<CodeSignatures>,
    adapters: Arc<[Adapter]>,
}

fn record(body: &InstanceBody) -> Option<ContentHash> {
    body.product.as_ref().map(|product| product.record)
}

impl Groups {
    pub(super) fn new(
        entry: &Identity,
        instances: &[Identity],
        materialized: &InstanceSet,
    ) -> Option<Self> {
        let plan = materialized.group_plan(entry, instances)?;
        let rows = instances
            .iter()
            .map(|identity| {
                let body = materialized.get(identity);
                Row {
                    record: record(body),
                    slots: body.slots.clone(),
                    signatures: body.signatures.clone(),
                    adapters: body.adapters.clone(),
                }
            })
            .collect();
        Some(Self {
            instances: instances.to_vec(),
            rows,
            foreign: materialized.foreign_addresses.clone(),
            plan,
        })
    }

    /// The same slots, signatures and shared adapters keep the prior
    /// validation and the prior strongly connected components. Read those
    /// fields only on changed definitions; a materialised instance is a
    /// function of its identity and published definition record.
    pub(super) fn update(&mut self, instances: &[Identity], materialized: &InstanceSet) -> bool {
        if self.instances != instances || self.foreign != materialized.foreign_addresses {
            return false;
        }
        let mut changed = Vec::new();
        for (i, (identity, row)) in instances.iter().zip(&self.rows).enumerate() {
            let body = materialized.get(identity);
            let live = record(body);
            // A constant's value can change under an unchanged record; the
            // signatures carry the value hashes the group binds.
            if live == row.record
                && live != Some(ContentHash::default())
                && body.signatures.values == row.signatures.values
            {
                continue;
            }
            if body.slots != row.slots
                || body.signatures != row.signatures
                || body.adapters != row.adapters
            {
                return false;
            }
            changed.push((i, identity, body.body, &body.signatures.values, live));
        }
        self.plan.update(
            changed
                .iter()
                .map(|(_, identity, body, values, _)| (*identity, *body, &values[..])),
        );
        for (i, _, _, _, live) in changed {
            self.rows[i].record = live;
        }
        true
    }
}
