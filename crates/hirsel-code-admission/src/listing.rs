//! Bounded inventory of the externally stored recipe objects with exchange state.
use crate::{
    AdmissionError, AdmissionLimits, Limit, LimitContext, ObjectKey, ObjectKind, charge_rows,
};
use hirsel_core_ids::ContentHash;
use hirsel_core_ir::{decode::Debit, release_recipe::Recipe};
use std::collections::{BTreeMap, btree_map::Entry};

pub struct ListedObject {
    pub len: u64,
    pub present: bool,
    pub installed: bool,
    pub received: bool,
    pub requested: bool,
}

impl ListedObject {
    pub fn new(len: u64) -> Self {
        Self {
            len,
            present: false,
            installed: false,
            received: false,
            requested: false,
        }
    }

    pub fn needed(&self) -> bool {
        !self.present && !self.received && !self.installed
    }
}

pub type Listing = BTreeMap<ObjectKey, ListedObject>;

pub fn listed_objects(
    root: ContentHash,
    recipe: &Recipe,
    limits: &AdmissionLimits,
    budget: &Debit<'_>,
) -> Result<Listing, AdmissionError> {
    let loose_bodies = recipe.bodies.iter().filter(|b| b.pack.is_none()).count();
    let raw_count = loose_bodies
        .checked_mul(2)
        .and_then(|n| n.checked_add(recipe.groups.len()))
        .and_then(|n| n.checked_add(recipe.packs.len()))
        .and_then(|n| n.checked_add(recipe.values.len()))
        .and_then(|n| n.checked_add(recipe.foreign_archives.len()));
    let count = raw_count
        .filter(|&n| n <= limits.closure_objects)
        .ok_or_else(|| {
            AdmissionError::limit_with(
                Limit::ClosureObjects,
                LimitContext {
                    recipe: Some(root),
                    object_kind: Some(ObjectKind::Recipe),
                    hash: Some(root),
                    used: Some(raw_count.map_or(u64::MAX, |n| n as u64)),
                    limit: Some(limits.closure_objects as u64),
                },
            )
        })?;
    if recipe.total_groups() > limits.members {
        return Err(AdmissionError::limit_with(
            Limit::Members,
            LimitContext {
                recipe: Some(root),
                object_kind: Some(ObjectKind::Recipe),
                hash: Some(root),
                used: Some(recipe.total_groups() as u64),
                limit: Some(limits.members as u64),
            },
        ));
    }
    charge_rows::<(ObjectKey, ListedObject)>(budget, count.saturating_mul(4))
        .map_err(|e| e.with_limit_context(Some(root), Some(ObjectKind::Recipe), Some(root)))?;
    let mut objects = Listing::new();
    let mut total = 0_u64;
    let rows = recipe
        .groups
        .iter()
        .map(|object| (ObjectKind::Group, object))
        .chain(recipe.packs.iter().map(|object| (ObjectKind::Body, object)))
        .chain(
            recipe
                .bodies
                .iter()
                .filter(|row| row.pack.is_none())
                .flat_map(|row| {
                    [
                        (ObjectKind::Body, &row.body),
                        (ObjectKind::Annex, &row.annex),
                    ]
                }),
        )
        .chain(
            recipe
                .values
                .iter()
                .map(|object| (ObjectKind::Value, object)),
        )
        .chain(
            recipe
                .foreign_archives
                .iter()
                .map(|object| (ObjectKind::ForeignArchive, object)),
        );
    for (kind, row) in rows {
        budget.check().map_err(|e| {
            AdmissionError::from(e).with_limit_context(Some(root), Some(kind), Some(row.hash))
        })?;
        let key = ObjectKey {
            kind,
            hash: row.hash,
        };
        match objects.entry(key) {
            Entry::Occupied(entry) if entry.get().len != row.len => {
                return Err(AdmissionError::Malformed(
                    "inconsistent lengths for an annex",
                ));
            }
            Entry::Occupied(_) => {}
            Entry::Vacant(entry) => {
                let next = total.checked_add(row.len);
                total = next
                    .filter(|&total| total <= limits.object_bytes)
                    .ok_or_else(|| {
                        AdmissionError::limit_with(
                            Limit::ObjectBytes,
                            LimitContext {
                                recipe: Some(root),
                                object_kind: Some(kind),
                                hash: Some(row.hash),
                                used: Some(next.unwrap_or(u64::MAX)),
                                limit: Some(limits.object_bytes),
                            },
                        )
                    })?;
                entry.insert(ListedObject::new(row.len));
            }
        }
    }
    Ok(objects)
}
