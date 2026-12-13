//! Operator commands compose the launcher's wire client and host operations.
use crate::launcher::session::{Attempt, Group};
use crate::operator::{self, Class, Pause, Phase, Report};
use hirsel_core_driver::code_store::CodeStore;
use hirsel_core_driver::native::recipe_build::{parse_root, unapproved_foreign};
use hirsel_core_ids::{ContentHash, hex};
use hirsel_core_ir::release_recipe::Recipe;
use std::collections::BTreeSet;
use std::io::Read;
use std::path::PathBuf;

use hirsel_cli_launcher::operator_cli::{bounds, bucket, config, context, desk, pitr, wait};
pub mod adopt;
#[cfg(test)]
mod asset_staging_law;
mod assets;
mod conversation;
mod decision;
#[cfg(test)]
mod deploy_ergonomics_law;
pub mod finite;
#[cfg(test)]
mod grants_law;
#[cfg(test)]
mod laws;
pub mod observe;
pub mod operators;
pub mod preview;
mod pump;
pub mod quota;
mod receipt;
pub mod repair;
mod restore_decision;
pub mod retire;
mod saved_plan;
#[cfg(test)]
mod scalar_law;
#[cfg(test)]
mod slice2_law;
mod source;
mod stack;
mod stack_bind;
#[cfg(test)]
mod stack_bind_law;
#[cfg(test)]
mod stack_rollback_law;
mod submit;
pub mod tail;
pub mod tape_capture;
mod template_audit;
#[cfg(test)]
mod template_stream_law;
pub mod upgrade;

pub use decision::decide;
pub use finite::get;
#[cfg(test)]
use hirsel_cli_launcher::operator_cli::test_root;
pub use saved_plan::inspect;
pub use stack_bind::stack_bind;
pub use submit::deploy;

use preview::{decision_json, grants_text, preview_json};
use pump::Pump;
use source::{Source, submission};

type Error = Box<dyn std::error::Error>;

const CHUNK: usize = 256 << 10;

fn class_name(class: Class) -> &'static str {
    hirsel_envelope::RefusalCode::from(class).as_str()
}

/// The Foreign and Exec approvals requested by the submitted source or recipe, sorted and unique.
struct Approvals {
    foreign: Vec<String>,
    exec: Vec<String>,
}

/// A grant the recipe binds that its declaration does not approve: the grant line and the
/// `program.grants` entry that approves it.
pub(super) struct Unapproved {
    grant: String,
    entry: String,
}

impl Approvals {
    fn check(&self, recipe: &Recipe) -> Option<Unapproved> {
        let foreign: BTreeSet<String> = self.foreign.iter().cloned().collect();
        if let Some(interface) = unapproved_foreign(recipe, &foreign) {
            return Some(Unapproved {
                grant: format!("Foreign={interface}"),
                entry: format!("Foreign({})", hirsel_config_schema::quote(interface)),
            });
        }
        let exec = self.exec.iter().cloned().collect();
        let request = hirsel_core_driver::exec_launch::unapproved(recipe, &exec)?;
        let (file, names) = request.split_once(' ').unwrap_or((&request, ""));
        let profiles: Vec<String> = names
            .split(',')
            .filter(|name| !name.is_empty())
            .map(hirsel_config_schema::quote)
            .collect();
        Some(Unapproved {
            entry: format!(
                "Exec(policy: {}, profiles: [{}])",
                hirsel_config_schema::quote(file),
                profiles.join(", ")
            ),
            grant: format!("Exec={request}"),
        })
    }
}

fn approvals(grants: hirsel_pkg::package_dir::Grants) -> Approvals {
    let exec: BTreeSet<String> = grants
        .exec
        .iter()
        .map(|binding| binding.request.text())
        .collect();
    Approvals {
        foreign: grants.foreign.into_iter().collect(),
        exec: exec.into_iter().collect(),
    }
}

/// The recipe a deploy or registration uploads from the operator's code store.
struct Upload {
    store: CodeStore,
    root: ContentHash,
    recipe: Recipe,
    limits: hirsel_core_driver::code_admission::AdmissionLimits,
}

impl Upload {
    fn open(
        root: Option<&str>,
        store: Option<PathBuf>,
        bounds: &operator::Bounds,
    ) -> Result<Self, Error> {
        let root = parse_root(root.ok_or("expected a recipe hash")?)?;
        let store = CodeStore::new(store.ok_or("requires --code-store DIR")?);
        let limits = bounds.admission()?;
        let recipe = hirsel_core_driver::code_admission::read_stored_recipe(&store, root, &limits)?;
        Ok(Self {
            store,
            root,
            recipe,
            limits,
        })
    }
}

fn request_id(text: Option<String>) -> Result<Vec<u8>, Error> {
    match text {
        Some(text) => hex::decode(&text)
            .filter(|d| d.len() == 16)
            .ok_or_else(|| "--request-id takes 32 hex digits".into()),
        None => {
            let mut d = vec![0; 16];
            std::fs::File::open("/dev/urandom")?.read_exact(&mut d)?;
            Ok(d)
        }
    }
}

fn report_json(report: &Report) -> serde_json::Value {
    let pause = match &report.pause {
        Pause::NotStarted => serde_json::json!({"state": "not started"}),
        Pause::AwaitWrite => serde_json::json!({"state": "awaiting a write"}),
        Pause::Measured(ns) => serde_json::json!({"state": "measured", "ns": ns.to_string()}),
        Pause::MeasurementLost => serde_json::json!({"state": "measurement lost"}),
        Pause::StartFailed(why) => serde_json::json!({"state": "start failed", "detail": why}),
    };
    serde_json::json!({
        "fetch_ns": report.fetch_ns.map(|v| v.to_string()),
        "assemble_ns": report.assemble_ns.map(|v| v.to_string()),
        "pause": pause,
        "preview": preview_json(&report.preview),
    })
}

fn attempt_hex(a: &Attempt) -> String {
    hex::encode(&a.bytes())
}

pub(super) fn principal_json(principal: &operator::Principal) -> serde_json::Value {
    match principal {
        operator::Principal::Uid(uid) => serde_json::json!({"uid": uid}),
        operator::Principal::Key(key) => serde_json::json!({"key": hex::encode(key)}),
        operator::Principal::HubClass(hub, param) => {
            serde_json::json!({"hub": hub, "param": param})
        }
    }
}

fn state_json(
    d: &[u8],
    principal: &operator::Principal,
    group: &Group,
    phase: &Phase,
) -> serde_json::Value {
    let mut out = serde_json::json!({
        "request": hex::encode(d),
        "principal": principal_json(principal),
        "group": group.name,
        "incarnation": group.incarnation.to_string(),
    });
    let fields = match phase {
        Phase::AwaitInput(a) => {
            serde_json::json!({"phase": "awaiting input", "attempt": attempt_hex(a)})
        }
        Phase::Admitting(a) => serde_json::json!({"phase": "admitting", "attempt": attempt_hex(a)}),
        Phase::AwaitConfirm(a) => {
            serde_json::json!({"phase": "awaiting confirmation", "attempt": attempt_hex(a)})
        }
        Phase::Assembling(a) => {
            serde_json::json!({"phase": "assembling", "attempt": attempt_hex(a)})
        }
        Phase::Preparing(a) => serde_json::json!({"phase": "preparing", "attempt": attempt_hex(a)}),
        Phase::Pending(a, v) => {
            serde_json::json!({"phase": "pending", "attempt": attempt_hex(a), "activation": v.to_string()})
        }
        Phase::Undecided(a, v, why) => {
            serde_json::json!({"phase": "reconciling", "attempt": attempt_hex(a), "activation": v.to_string(), "reason": why})
        }
        Phase::Installed(v, assembly, report) => serde_json::json!({
            "phase": "installed", "activation": v.to_string(), "assembly": hex::encode(assembly), "report": report_json(report),
        }),
        Phase::AwaitStore(_) => serde_json::json!({"phase":"awaiting child acceptance"}),
        Phase::Retiring => serde_json::json!({"phase":"retiring"}),
        Phase::Retired => serde_json::json!({"phase":"retired"}),
        Phase::Failed(class, detail, report) => serde_json::json!({
            "phase": "failed", "class": class_name(*class), "detail": detail, "report": report_json(report),
        }),
        Phase::AwaitDecision(decision) => {
            serde_json::json!({"phase": "awaiting a decision", "decision": decision_json(decision)})
        }
    };
    for (key, value) in fields.as_object().unwrap() {
        out[key] = value.clone();
    }
    out
}
