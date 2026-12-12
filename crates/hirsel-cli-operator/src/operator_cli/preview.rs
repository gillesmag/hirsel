//! Semantic facts projected from the operator protocol.
use crate::launcher::session::Grants;
use crate::operator::{
    ClassLine, ClassOrigin, ClassRoom, Code, Decision, DecisionStage, Disposal, EntryChange,
    HeldBy, HeldFate, Migration, Preview,
};
use hirsel_core_ids::hex;

pub(super) fn disposal_name(disposal: Disposal) -> &'static str {
    match disposal {
        Disposal::Keep => "keep",
        Disposal::Delete => "delete",
    }
}

pub(super) fn class_json(
    class: &ClassLine,
    tenant: &str,
    app: &str,
    string_counts: bool,
) -> serde_json::Value {
    use hirsel_core_ids::launch::GrantKind;
    use serde_json::json;

    let code = match &class.code {
        Code::Pinned(recipe) => json!({"pinned": hex::encode(recipe)}),
        Code::Published(roots, templates) => json!({"published": {
            "package_roots": roots.iter().map(|root| hex::encode(root)).collect::<Vec<_>>(),
            "templates": templates,
        }}),
    };
    let reason = class.process_reason();
    let owner = if tenant.is_empty() { app } else { tenant };
    let process = reason.is_some() || matches!(class.room, Some(ClassRoom::Process));
    const SHARED: &str = "share a PID, memory and seed exposure, side channels and crash fate";
    let mut warnings = Vec::new();
    if matches!(reason, Some(crate::operator::ProcessReason::Grant(_))) {
        warnings.push("HOST: this code can act as this host's operator".to_owned());
    }
    let room = if process {
        json!("Process")
    } else if let Some(ClassRoom::ScopedPool(max_pools)) = class.room {
        warnings.push(format!(
            "Births in the same partition {SHARED}; different partitions do not share a pack host"
        ));
        json!({"scoped_pool": {"max_pools": max_pools}})
    } else {
        let name = match &class.room {
            Some(ClassRoom::Pool(name)) => name.clone(),
            _ if matches!(class.code, Code::Published(..)) => format!("{owner}/{}", class.param),
            _ => owner.to_owned(),
        };
        warnings.push(format!(
            "Births of every class that runs in pool `{name}` {SHARED}"
        ));
        json!({"pool": name})
    };
    if class.ceiling.other.iter().any(|grant| {
        matches!(grant.kind, GrantKind::Secret | GrantKind::Cred)
            && grant
                .values
                .get(1)
                .is_some_and(|policy| policy.contains("tls_send("))
    }) {
        warnings.push("tls_send: the peer can echo secret bytes back to this code".to_owned());
    }
    let mut calls = Vec::new();
    for grant in &class.ceiling.other {
        let (Some(parameter), [name]) = (&grant.parameter, grant.values.as_slice()) else {
            continue;
        };
        match grant.kind {
            GrantKind::Hub => calls.push(json!({
                "parameter": parameter, "hub": app, "entry": name, "max_argument_bytes": 65536,
                "max_reply_bytes": 65536,
                "flow": "The child can send anything it can read and receive anything the Hub returns, within the entry's reply limit."
            })),
            GrantKind::Places => calls.push(json!({
                "parameter": parameter, "hub": app, "class": name, "methods": ["ensure", "list"],
                "partition": "child birth", "charged_to": name
            })),
            _ => {}
        }
    }
    let mut shown = json!({
        "param": class.param,
        "code": code,
        "ceiling": class.ceiling.lines().collect::<Vec<_>>(),
        "room": room,
        "warnings": warnings,
        "fork": class.fork.unwrap_or(false),
        "asset_bytes": if string_counts { json!(class.asset_bytes.to_string()) } else { json!(class.asset_bytes) },
        "children": if string_counts { json!(class.children.to_string()) } else { json!(class.children) },
        "memory_bytes": class.memory.map(|v| v.to_string()),
        "retire": disposal_name(class.retire),
    });
    if !calls.is_empty() {
        shown["calls"] = calls.into();
    }
    if let Some(ClassOrigin::Suffix(name)) = &class.origin {
        shown["origin"] = json!(name);
    }
    if let Some(cores) = &class.ceiling.cores {
        shown["cores"] = json!(cores.dedicated);
    }
    if let Some(net) = &class.net_allowances {
        let mut net_obj = serde_json::Map::new();
        if net.tcp_kernel_bytes > 0 {
            net_obj.insert(
                "tcp_kernel_bytes".into(),
                if string_counts {
                    json!(net.tcp_kernel_bytes.to_string())
                } else {
                    json!(net.tcp_kernel_bytes)
                },
            );
        }
        if net.udp_kernel_bytes > 0 {
            net_obj.insert(
                "udp_kernel_bytes".into(),
                if string_counts {
                    json!(net.udp_kernel_bytes.to_string())
                } else {
                    json!(net.udp_kernel_bytes)
                },
            );
        }
        if net.busy_poll_us > 0 {
            net_obj.insert("busy_poll_us".into(), json!(net.busy_poll_us));
        }
        if net.hw_timestamps {
            net_obj.insert("hw_timestamps".into(), json!(true));
        }
        if !net_obj.is_empty() {
            shown["net_allowances"] = serde_json::Value::Object(net_obj);
        }
    }
    shown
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::operator::{ClassLine, Code, Disposal, NetAllowances};

    #[test]
    fn class_json_forces_process_and_renders_non_default_net_allowances() {
        let mut class = ClassLine {
            param: "workers".into(),
            code: Code::Pinned([0xaa; 32]),
            ceiling: crate::operator::ClassCeiling {
                cores: None,
                other: Vec::new(),
            },
            children: 8,
            memory: None,
            retire: Disposal::Keep,
            room: None,
            fork: None,
            origin: None,
            asset_bytes: 0,
            net_allowances: Some(NetAllowances {
                tcp_kernel_bytes: 64 * 1024 * 1024,
                udp_kernel_bytes: 16 * 1024 * 1024,
                busy_poll_us: 50,
                hw_timestamps: true,
            }),
        };
        let shown = class_json(&class, "acme", "hub", false);
        assert_eq!(shown["room"], "Process");
        assert_eq!(
            shown["net_allowances"],
            serde_json::json!({
                "tcp_kernel_bytes": 64 * 1024 * 1024,
                "udp_kernel_bytes": 16 * 1024 * 1024,
                "busy_poll_us": 50,
                "hw_timestamps": true,
            })
        );
        for (busy_poll_us, hw_timestamps, process) in
            [(0, false, false), (1, false, true), (0, true, true)]
        {
            let net = class.net_allowances.as_mut().unwrap();
            net.busy_poll_us = busy_poll_us;
            net.hw_timestamps = hw_timestamps;
            assert_eq!(
                class_json(&class, "acme", "hub", false)["room"] == "Process",
                process
            );
        }
        class.net_allowances = None;
        class.ceiling.cores = Some(crate::operator::CoreAllowances { dedicated: 2 });
        let shown = class_json(&class, "acme", "hub", false);
        assert_eq!(shown["room"], "Process");
        assert_eq!(shown["cores"], 2);
        assert_eq!(shown["ceiling"], serde_json::json!(["Cores=2"]));
        class.ceiling.cores = Some(crate::operator::CoreAllowances { dedicated: 0 });
        assert_eq!(
            class_json(&class, "acme", "hub", false)["room"]["pool"],
            "acme"
        );
        class.ceiling.other.push(crate::operator::CeilingBinding {
            kind: hirsel_core_ids::launch::GrantKind::Handover,
            parameter: None,
            values: vec!["Handover".into()],
        });
        let shown = class_json(&class, "acme", "hub", false);
        assert_eq!(shown["room"], "Process");
        assert_eq!(shown["ceiling"], serde_json::json!(["Handover", "Cores=0"]));
    }
}
