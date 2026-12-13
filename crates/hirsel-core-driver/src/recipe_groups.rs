//! The previous resident build's release units and canonical recipe groups.

use crate::instances::{Adapter, CodeSignatures, InstanceMeta, InstanceSet};
use hirsel_core_ids::ContentHash;
use hirsel_core_ir::release_recipe::{BodyRef, InlineGroup};
use hirsel_core_ir::{Identity, address::GroupPlan};
use std::collections::BTreeMap;
use std::sync::Arc;

/// What one entry's last local publication prepared, so the next one
/// prepares only the units an edit touched. Each table holds one build's
/// closure: a build replaces its rows and group classes with its own, and a
/// changed package image starts the rows again.
#[derive(Default)]
pub(crate) struct ReleaseTable {
    /// The package image the rows were prepared over.
    pub(super) image: Option<ContentHash>,
    /// Interned source files referenced by `rows`: `(path, digest, requested)`.
    pub(super) files: Vec<(Arc<str>, ContentHash, bool)>,
    /// In instance order. A warm walk merges the two sorted sequences.
    pub(super) rows: Vec<Box<UnitRow>>,
    pub(super) roots: BTreeMap<Identity, RootBody>,
    /// Each group frame's class: its inline row, or none for a group object.
    pub(super) classes: Vec<(ContentHash, Option<InlineGroup>)>,
    pub(super) groups: Option<Groups>,
}

/// Entry and factory annexes carry request-specific declarations. Retain
/// only the unbound code and sites of these roots, never their annexes.
pub(super) struct RootBody {
    pub(super) record: ContentHash,
    pub(super) function: hirsel_core_ir::FuncId,
    pub(super) body: ContentHash,
    pub(super) code: crate::instances::BodyCode,
    pub(super) sites: Arc<crate::instances::CompactSites>,
}

impl RootBody {
    pub(super) fn matches(&self, meta: InstanceMeta<'_>) -> bool {
        meta.record == Some(self.record) && meta.body == self.body && meta.function == self.function
    }
}

/// A release unit's inputs and what its preparation made. These are the
/// inputs of its memo key (`memo_key`): the instance's definition record,
/// body, function and value hashes, and the files its anchored items are in.
/// Equal inputs make an equal annex, as sites resolve by file path and offset.
pub(super) struct UnitRow {
    pub(super) identity: Identity,
    /// None for a glue instance, which has no published definition.
    pub(super) record: Option<ContentHash>,
    pub(super) body: ContentHash,
    pub(super) function: hirsel_core_ir::FuncId,
    pub(super) values: crate::instances::Bindings,
    pub(super) value_hashes: Vec<ContentHash>,
    /// Indices into `ReleaseTable::files` for the files its anchored items are in.
    pub(super) files: Box<[u32]>,
    pub(super) memo: ContentHash,
    /// Its body and annex refs, unless its unit came from the unit index.
    pub(super) made: Option<Made>,
}

/// Unchanged packs are republished by hash. Keep compact code and unbound
/// sites only for units that needed rematerialisation on a file edit.
/// A subsequent edit can relocate them without repeating specialisation.
pub(super) struct Made {
    pub(super) code: BodyRef,
    pub(super) rebind: Option<(
        crate::instances::BodyCode,
        Arc<crate::instances::CompactSites>,
    )>,
}

impl UnitRow {
    /// All of the memo inputs except the positions supplied by the files.
    pub(super) fn same_instance(&self, instance: InstanceMeta<'_>) -> bool {
        // An unframed definition has no record yet to compare.
        self.record != Some(ContentHash::default())
            && instance.record == self.record
            && instance.body == self.body
            && instance.function == self.function
            && *instance.values == self.values
            && instance.signatures.values == self.value_hashes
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
    body: ContentHash,
    slots: Arc<[Identity]>,
    signatures: Arc<CodeSignatures>,
    adapters: Arc<[Adapter]>,
}

impl Groups {
    pub(super) fn new(
        roots: &[Identity],
        instances: &[Identity],
        materialized: &InstanceSet,
    ) -> Option<Self> {
        let plan = materialized.group_plan(roots, instances)?;
        let rows = instances
            .iter()
            .map(|identity| {
                let meta = materialized.meta(identity);
                Row {
                    record: meta.record,
                    body: meta.body,
                    slots: Arc::clone(meta.slots),
                    signatures: Arc::clone(meta.signatures),
                    adapters: Arc::clone(meta.adapters),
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
            let meta = materialized.meta_at(i, identity);
            let live = meta.record;
            // A constant's value can change under an unchanged record; the
            // signatures carry the value hashes the group binds. Placement
            // adapters have `record == None`, so compare `body` too.
            if live == row.record
                && live != Some(ContentHash::default())
                && meta.body == row.body
                && meta.signatures.values == row.signatures.values
            {
                continue;
            }
            if *meta.slots != row.slots
                || *meta.signatures != row.signatures
                || *meta.adapters != row.adapters
            {
                return false;
            }
            changed.push((i, identity, meta.body, &meta.signatures.values, live));
        }
        self.plan.update(
            changed
                .iter()
                .map(|(_, identity, body, values, _)| (*identity, *body, &values[..])),
        );
        for (i, _, body, _, live) in changed {
            self.rows[i].record = live;
            self.rows[i].body = body;
        }
        true
    }
}
