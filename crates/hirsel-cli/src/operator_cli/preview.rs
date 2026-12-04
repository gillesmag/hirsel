//! Semantic facts projected from the operator protocol.
use crate::launcher::session::Grants;
use crate::operator::{
    ClassLine, ClassTemplate, Decision, DecisionStage, Disposal, EntryChange, HeldBy, HeldFate,
    Migration, Preview,
};
use hirsel_core_ids::hex;

pub(super) fn disposal_name(disposal: Disposal) -> &'static str {
    match disposal {
        Disposal::Keep => "keep",
        Disposal::Delete => "delete",
    }
}

pub(super) fn class_json(class: &ClassLine, string_counts: bool) -> serde_json::Value {
    use hirsel_core_ir::release_recipe::GrantKind;
    use serde_json::json;

    let (template, open, grants) = match &class.template {
        ClassTemplate::Fixed(line) => {
            let grants = line
                .bindings
                .iter()
                .map(|binding| {
                    let name = hirsel_pkg::grant::GRANT_NAMES[binding.kind as usize];
                    match binding.kind {
                        GrantKind::Secret | GrantKind::Cred => {
                            format!("{name}:{}={}", binding.param, binding.values.join(" "))
                        }
                        GrantKind::Dir
                        | GrantKind::Env
                        | GrantKind::Exec
                        | GrantKind::Foreign
                        | GrantKind::Loader
                        | GrantKind::Net => {
                            format!("{name}={}", binding.values.join(";"))
                        }
                        _ => name.to_owned(),
                    }
                })
                .collect::<Vec<_>>();
            (Some(hex::encode(&line.recipe)), None, grants)
        }
        ClassTemplate::Open(line) => (
            None,
            Some(json!({
                "package_roots": line.package_roots.iter().map(|v| hex::encode(v)).collect::<Vec<_>>(),
                "templates": line.templates,
            })),
            line.kinds
                .iter()
                .map(|kind| kind.name().to_owned())
                .collect(),
        ),
    };
    json!({
        "param": class.param,
        "template": template,
        "open": open,
        "grants": grants,
        "children": if string_counts { json!(class.children.to_string()) } else { json!(class.children) },
        "memory_bytes": class.memory.map(|v| v.to_string()),
        "retire": disposal_name(class.retire),
    })
}

/// The decision a held request awaits, as `hirsel op decide` and State print it.
pub(super) fn decision_json(decision: &Decision) -> serde_json::Value {
    let stage = match decision.stage {
        DecisionStage::Retirement(_) => "retirement",
        DecisionStage::Creation => "creation",
        DecisionStage::Class => "class",
        DecisionStage::Admission => "admission",
        DecisionStage::Prepared => "prepared",
    };
    // What an approved retirement does with the group's store.
    let store = match decision.stage {
        DecisionStage::Retirement(disposal) => Some(disposal_name(disposal)),
        _ => None,
    };
    let migration = decision.migration.as_ref().map(migration_json);
    let approvals = decision.approvals.as_ref().map(|a| {
        serde_json::json!({"recipe": hex::encode(&a.r), "foreign": a.foreign, "exec": a.exec, "text": a.text})
    });
    let triggers = preview_json(&Preview {
        triggers: decision.triggers.clone(),
        ..Preview::default()
    })["triggers"]
        .clone();
    serde_json::json!({
        "gate_toolchain": decision.gate_toolchain.as_deref().map(hex::encode),
        "tree": decision.tree.as_deref().map(hex::encode),
        "root": decision.root.as_deref().map(hex::encode),
        "stage": stage,
        "store": store,
        "grants": grants_json(&decision.grants),
        "approvals": approvals,
        "migration": migration,
        "triggers": triggers,
        "classes": decision.classes.iter().map(|c| serde_json::json!({"param": c.param, "children": c.children})).collect::<Vec<_>>(),
    })
}

/// A grant diff in the decision's text form (launch.md "Deploy preview"): each line as the
/// host wrote it, a class line with its whole preview beneath it.
pub(super) fn grants_text(grants: &Grants) -> Vec<String> {
    let added = grants.added.iter().map(|l| format!("+ {l}"));
    added
        .chain(grants.removed.iter().map(|l| format!("- {l}")))
        .collect()
}

pub(super) fn grants_json(grants: &Grants) -> serde_json::Value {
    serde_json::json!({"added": grants.added, "removed": grants.removed})
}

pub(super) fn preview_json(preview: &Preview) -> serde_json::Value {
    const CLASSES: [&str; 5] = ["cancelling", "held", "gone", "changed", "unchanged"];
    const KINDS: [&str; 4] = ["compute", "transact", "query", "granted"];
    let entries: Vec<_> = preview
        .entries
        .iter()
        .map(|e| {
            let change = match e.change {
                EntryChange::Added => "added",
                EntryChange::Removed => "removed",
                EntryChange::Changed => "changed",
                EntryChange::Unchanged => "unchanged",
            };
            serde_json::json!({"identity": hex::encode(&e.identity), "change": change, "previous_revision":e.previous_revision.as_deref().map(hex::encode),"revision":e.revision.as_deref().map(hex::encode)})
        })
        .collect();
    let rows: Vec<_> = preview
        .triggers
        .rows
        .iter()
        .map(|t| {
            let hold = t.hold.map(|hold| match hold {
                HeldBy::Cut => serde_json::json!({"by": "cut"}),
                HeldBy::Revision(same) => serde_json::json!({"by": "revision", "same_code": same}),
                HeldBy::Request(same) => serde_json::json!({"by": "request", "same_code": same}),
            });
            serde_json::json!({
                "class": CLASSES[t.class as usize], "kind": KINDS[t.kind as usize],
                "path": entry_path(&t.path), "schema": hex::encode(&t.schema), "hold": hold,
                "fate": t.fate.map(HeldFate::name), "count": t.count.to_string(),
                "earliest_due": t.earliest_due.to_string(),
            })
        })
        .collect();
    let unmatched: Vec<_> = preview
        .triggers
        .unmatched
        .iter()
        .map(|p| entry_path(p))
        .collect();
    serde_json::json!({
        "grants": grants_json(&preview.grants), "entries": entries,
        "triggers": {"rows": rows, "unmatched": unmatched},
        "migration": preview.migration.as_ref().map(migration_json),
    })
}

fn migration_json(m: &Migration) -> serde_json::Value {
    serde_json::json!({
        "digest": hex::encode(&m.digest),
        "changes": m.changes,
        "plan_digest": hex::encode(&m.plan_digest),
    })
}

/// An entry path as `--held-entry` takes it: its text, or hex when it is not UTF-8.
fn entry_path(path: &[u8]) -> String {
    std::str::from_utf8(path).map_or_else(|_| hex::encode(path), str::to_owned)
}
