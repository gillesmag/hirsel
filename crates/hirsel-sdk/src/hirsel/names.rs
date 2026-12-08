//! Package-local identifier scopes for generated `place.hirsel` and `live.hirsel`.
use crate::{binding::BindingEntry, stubs::export_ident};

pub(super) struct PlannedEntry {
    pub(super) fn_name: String,
    pub(super) type_prefix: String,
    pub(super) slot_stems: Vec<String>,
}

fn component(source: &str) -> String {
    // `__` separates components. No encoded component starts or ends with an
    // underscore or contains `__`, so literal punctuation cannot mimic it.
    let verbatim = !source.is_empty()
        && !source.starts_with('_')
        && !source.ends_with('_')
        && !source.contains("__")
        && source
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'_');
    export_ident(source, verbatim)
}

pub(super) fn plan_names(entries: &[BindingEntry<'_>]) -> Vec<PlannedEntry> {
    entries
        .iter()
        .map(|entry| {
            let scope = entry
                .key
                .components()
                .map(component)
                .collect::<Vec<_>>()
                .join("__");
            // Role prefixes separate user exports, their slot helpers and the
            // generated API. A terminator keeps helper suffixes outside the key.
            PlannedEntry {
                fn_name: format!("entry_{scope}__z"),
                type_prefix: format!("Entry_{scope}__z"),
                slot_stems: entry
                    .slots()
                    .iter()
                    .map(|slot| format!("slot_{scope}__{}__z", component(&slot.name)))
                    .collect(),
            }
        })
        .collect()
}
