//! Collision-free identifier planning for generated `place.hirsel` and `live.hirsel` modules.
use super::schema::{sanitize_lower_ident, sanitize_upper_ident};
use crate::binding::BindingEntry;
use std::collections::{BTreeMap, BTreeSet};

const RESERVED_FUNCS: &[&str] = &[
    "acknowledge",
    "binding",
    "book",
    "close",
    "default_access",
    "default_limits",
    "entry_keys",
    "entry_metas",
    "last_close_code",
    "notify",
    "open_dial",
    "open_live",
    "open_live_notifying",
    "open_live_notifying_with_wake",
    "open_route",
    "pending",
    "pending_arguments_authorized",
    "place_digest",
    "place_target",
    "poll_finished",
    "poll_finished_visiting",
    "posted_wake",
    "publication",
    "pull",
    "raw_client",
    "raw_session",
    "reconnect",
    "release",
    "reopen",
    "resume_at",
    "status",
    "version",
    "wait_for",
    "wait_ready",
    "wait_ticket",
    "wait_visiting",
    "wrap_client",
];

pub(super) struct PlannedEntry {
    pub(super) fn_name: String,
    pub(super) type_prefix: String,
    pub(super) slot_stems: Vec<String>,
}

pub(super) fn plan_names(entries: &[BindingEntry<'_>]) -> Vec<PlannedEntry> {
    let mut leaf_counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut slot_counts: BTreeMap<String, usize> = BTreeMap::new();
    for entry in entries {
        *leaf_counts
            .entry(sanitize_lower_ident(entry.entry_name()))
            .or_default() += 1;
        for slot in entry.slots() {
            *slot_counts
                .entry(sanitize_lower_ident(&slot.name))
                .or_default() += 1;
        }
    }

    let mut used_fns: BTreeSet<String> = RESERVED_FUNCS.iter().map(|s| (*s).to_owned()).collect();
    let mut used_types: BTreeSet<String> = BTreeSet::new();
    let mut planned = Vec::with_capacity(entries.len());

    for (i, entry) in entries.iter().enumerate() {
        let leaf = sanitize_lower_ident(entry.entry_name());
        let base_fn = if leaf_counts[&leaf] == 1 && !used_fns.contains(&leaf) {
            leaf
        } else {
            let mut parts: Vec<String> = entry
                .module_path()
                .iter()
                .map(|m| sanitize_lower_ident(m))
                .collect();
            parts.push(leaf);
            parts.join("_")
        };
        let mut fn_name = base_fn.clone();
        if !used_fns.insert(fn_name.clone()) {
            fn_name = format!("{base_fn}_{i}");
            let mut suffix = i;
            while !used_fns.insert(fn_name.clone()) {
                suffix += 1;
                fn_name = format!("{base_fn}_{suffix}");
            }
        }

        let base_ty = sanitize_upper_ident(&fn_name);
        let mut type_prefix = base_ty.clone();
        if !used_types.insert(type_prefix.clone()) {
            type_prefix = format!("{base_ty}{i}");
            let mut suffix = i;
            while !used_types.insert(type_prefix.clone()) {
                suffix += 1;
                type_prefix = format!("{base_ty}{suffix}");
            }
        }

        let mut used_slot_stems: BTreeSet<String> = BTreeSet::new();
        let mut slot_stems = Vec::with_capacity(entry.slots().len());
        for (s, slot) in entry.slots().iter().enumerate() {
            let slot_leaf = sanitize_lower_ident(&slot.name);
            let candidate = if slot_counts[&slot_leaf] == 1
                && !used_slot_stems.contains(&slot_leaf)
                && !used_fns.contains(&format!("{slot_leaf}_rows"))
                && !used_fns.contains(&format!("{slot_leaf}_map"))
                && !used_fns.contains(&format!("rows_{slot_leaf}"))
                && !used_fns.contains(&format!("map_{slot_leaf}"))
                && !used_fns.contains(&format!("get_{slot_leaf}"))
            {
                slot_leaf
            } else {
                format!("{fn_name}_{slot_leaf}")
            };
            let mut stem = candidate.clone();
            if !used_slot_stems.insert(stem.clone())
                || used_fns.contains(&format!("{stem}_rows"))
                || used_fns.contains(&format!("{stem}_map"))
                || used_fns.contains(&format!("rows_{stem}"))
                || used_fns.contains(&format!("map_{stem}"))
                || used_fns.contains(&format!("get_{stem}"))
            {
                stem = format!("{candidate}_{s}");
            }
            used_fns.insert(format!("{stem}_rows"));
            used_fns.insert(format!("{stem}_map"));
            used_fns.insert(format!("rows_{stem}"));
            used_fns.insert(format!("map_{stem}"));
            used_fns.insert(format!("get_{stem}"));
            slot_stems.push(stem);
        }

        planned.push(PlannedEntry {
            fn_name,
            type_prefix,
            slot_stems,
        });
    }
    planned
}
