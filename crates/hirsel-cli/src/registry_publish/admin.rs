//! Administration of a registry through its authenticated logs.

use super::signer::ssh::fingerprint;
use hirsel_cli_args::agent_contract::{Refusal, Result};
use hirsel_cli_args::{RegistryAdminOption, Request};
use hirsel_pkg::package_manifest::name::registry_scope;
use hirsel_pkg::package_store::PackageStore;
use hirsel_pkg::registry_fetch::now;
use hirsel_pkg::registry_verify::{Grant, Role};
use serde_json::{Value, json};
use std::path::PathBuf;

type ForgeAccount = (String, String, String);
type EnrollmentEvidence = (
    String,
    Option<String>,
    Option<ForgeAccount>,
    Value,
    Vec<serde::de::IgnoredAny>,
);

pub(crate) fn scope(request: Request<RegistryAdminOption>) -> Result<(Value, Vec<String>)> {
    let scope = request
        .positional
        .as_deref()
        .filter(|scope| registry_scope(scope))
        .ok_or_else(|| {
            Refusal::usage("registry scope requires a scope of the form HOST or HOST/TENANT")
        })?;
    let store = PackageStore::new(None).map_err(Refusal::internal)?;
    let client = store.registry_scope(scope).map_err(Refusal::usage)?;
    let now = now().map_err(Refusal::internal)?;
    let head = client.release_checkpoint(now).map_err(Refusal::trust)?;
    let history = client.scope_history(&head, scope).map_err(Refusal::trust)?;
    let Some((initial, current)) = history.changes.first().zip(history.changes.last()) else {
        return Err(
            Refusal::refused("authority", "the scope is unclaimed").field("scope", json!(scope))
        );
    };
    let evidence = initial.evidence.ok_or_else(invalid_evidence)?;
    let raw = client
        .evidence(evidence, 64 << 20)
        .map_err(Refusal::trust)?;
    let (channel, list, account, enrollment, _fetches): EnrollmentEvidence =
        serde_json::from_slice(&raw).map_err(|_| invalid_evidence())?;
    let origin = client.route().origin().to_string();
    if enrollment
        != json!([
            "hirsel-enroll-v1",
            origin,
            scope,
            history.initial_grants_wire
        ])
        || !valid_channel(&channel, list.as_deref(), account.as_ref())
    {
        return Err(invalid_evidence());
    }
    let mode = if client.route().preview() {
        "preview"
    } else {
        "witnessed"
    };
    let mut warnings = Vec::new();
    if list.as_deref() == Some("login") {
        warnings.push("login-key-proof");
    }
    if recovery_file(scope).is_some_and(|path| path.is_file()) {
        warnings.push("recovery-on-disk");
    }
    if current
        .binding
        .grants
        .iter()
        .any(|grant| grant.role == Role::Owner && grant.subject[0] != "ml-dsa-65")
    {
        warnings.push("classical-owner");
    }
    let proof = json!({
        "channel": channel,
        "list": list,
        "account": account,
        "digest": format!("sha256:{}", hirsel_core_ids::hex::encode(&evidence)),
    });
    let history_rows = history
        .changes
        .iter()
        .map(|change| {
            json!({
                "generation": change.binding.generation.to_string(),
                "leaf": change.index.to_string(),
                "time": change.time.to_string(),
                "grants": change.binding.grants.iter().map(grant_receipt).collect::<Vec<_>>(),
            })
        })
        .collect::<Vec<_>>();
    let packages = history
        .releases
        .iter()
        .map(|release| {
            json!({
                "name": release.id().name,
                "version": release.version().to_string(),
                "root": release.root().to_string(),
                "release": release.index().to_string(),
            })
        })
        .collect::<Vec<_>>();
    let grants = current
        .binding
        .grants
        .iter()
        .map(grant_receipt)
        .collect::<Vec<_>>();
    let generation = current.binding.generation.to_string();
    let mut human = vec![
        format!("{scope} on {origin} ({mode})"),
        format!("proof {channel}"),
        format!("generation {generation}"),
    ];
    for grant in &grants {
        human.push(format!("  {grant}"));
    }
    for change in &history_rows {
        human.push(format!("  {change}"));
    }
    for package in &packages {
        human.push(format!("  {package}"));
    }
    for warning in &warnings {
        human.push(format!("warning: {warning}"));
    }
    Ok((
        json!({
            "ok": true, "verb": "scope", "origin": origin, "mode": mode, "warnings": warnings,
            "scope": {"name": scope, "generation": generation, "proof": proof, "grants": grants},
            "witnesses": client.route().witnesses(), "history": history_rows, "packages": packages,
        }),
        human,
    ))
}

fn invalid_evidence() -> Refusal {
    Refusal::trust("invalid scope enrollment evidence")
}

fn valid_channel(channel: &str, list: Option<&str>, account: Option<&ForgeAccount>) -> bool {
    let valid_account = account.is_some_and(|(kind, base, id)| {
        matches!(kind.as_str(), "github" | "gitlab" | "forgejo")
            && base.parse::<ureq::http::Uri>().ok().is_some_and(|uri| {
                uri.scheme_str() == Some("https") && uri.host().is_some() && uri.query().is_none()
            })
            && !base.contains(['@', '#'])
            && hirsel_pkg::registry_verify::decimal(id).is_some_and(|id| id > 0)
    });
    match channel {
        "forge-keys" => matches!(list, Some("signing" | "login")) && valid_account,
        "forge-bio" | "forge-org" => list.is_none() && valid_account,
        "dns" | "https" | "self-certified" => list.is_none() && account.is_none(),
        _ => false,
    }
}

fn grant_receipt(grant: &Grant) -> Value {
    let fingerprint = fingerprint(&grant.subject);
    let (_, fingerprint) = fingerprint.split_once(' ').expect("kind and fingerprint");
    let mut value = json!({"kind": grant.subject[0], "fingerprint": fingerprint});
    match &grant.role {
        Role::Owner => value["role"] = json!("owner"),
        Role::Publisher { packages, advise } => {
            value["role"] = json!("publisher");
            value["packages"] = json!(packages);
            value["actions"] = if *advise {
                json!(["advise", "publish"])
            } else {
                json!(["publish"])
            };
        }
    }
    if grant.subject[0] == "oidc" {
        for (i, field) in ["issuer", "repo_id", "workflow", "environment"]
            .into_iter()
            .enumerate()
        {
            value[field] = grant.subject[i + 1].clone();
        }
    }
    value
}

fn recovery_file(scope: &str) -> Option<PathBuf> {
    let absolute = |name| {
        std::env::var_os(name)
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
    };
    let data = absolute("XDG_DATA_HOME")
        .or_else(|| absolute("HOME").map(|home| home.join(".local/share")))?;
    Some(
        data.join("hirsel/recovery")
            .join(format!("{}.txt", scope.replace('/', "_"))),
    )
}
