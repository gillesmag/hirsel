use super::{
    BindingIr, Describe, Error,
    binding::{BindingEntry, EntryBinding},
};
use serde_json::{Value, json};

/// Serialize the Describe schemas in the documented SDK manifest format.
pub fn manifest_json(describe: &Describe) -> Result<String, Error> {
    render(&BindingIr::from_describe(describe)?)
}

pub(super) fn render(describe: &BindingIr<'_>) -> Result<String, Error> {
    let mut text = serde_json::to_string(&value(describe))?;
    text.push('\n');
    Ok(text)
}

pub(super) fn value(describe: &BindingIr<'_>) -> Value {
    let entries: Vec<_> = describe.entries.iter().map(entry_json).collect();
    let mut manifest = json!({
        "version": 2,
        "launch": {
            "digest": describe.digest,
            "target": describe.target,
            "n_place": describe.n_place.to_string(),
            "revision": describe.revision,
        },
        "tables": describe.tables,
        "entries": entries,
    });
    if !describe.hooks.is_empty() {
        manifest["hooks"] = json!(
            describe
                .hooks
                .iter()
                .map(|hook| json!({
                    "role": hook.role,
                    "identity": hook.identity,
                    "revision": hook.revision,
                    "byte_limit": hook.byte_limit.to_string(),
                    "step_limit": hook.step_limit.to_string(),
                }))
                .collect::<Vec<_>>()
        );
    }
    manifest
}

fn entry_json(entry: &BindingEntry<'_>) -> Value {
    let mut value = json!({
        "module": entry.key.module,
        "name": entry.key.name,
        "kind": entry.kind(),
        "recovery": entry.recovery(),
        "identity": entry.identity,
        "revision": entry.revision,
        "args_fp": entry.args_fp.to_string(),
        "result_fp": entry.result_fp.to_string(),
        "args": entry.args,
        "result": entry.result(),
        "slots": entry.slots(),
    });
    if let Some(retention) = entry.binding.retention() {
        value["retention"] = json!(retention);
    }
    match entry.binding {
        EntryBinding::Room { room, .. } => value["room"] = json!(room),
        EntryBinding::Event { payload, .. } => value["event"] = json!({"payload":payload}),
        _ => {}
    }
    value
}
