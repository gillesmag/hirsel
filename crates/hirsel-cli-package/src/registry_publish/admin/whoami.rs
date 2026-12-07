//! The Directory suggests scopes. Only included release-log grants authorize a role.

use super::super::contract::{self, Outcome, Refusal, Result};
use super::super::{receipt, signer::Signers, signer_refusal};
use super::{AdminOptions, Receipt, rebind};
use hirsel_envelope::RefusalCode;
use hirsel_pkg_registry::package_sources::PackageSources;
use hirsel_pkg_registry::registry_fetch::now;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::io::Read;

#[derive(Deserialize)]
struct Hints {
    fingerprint: String,
    scopes: Vec<Candidate>,
}

#[derive(Deserialize)]
struct Candidate {
    scope: String,
}

pub(super) fn run(opts: AdminOptions) -> Result<Receipt> {
    let store = PackageSources::new(None).map_err(Refusal::internal)?;
    let agent = store
        .transport
        .agent()
        .map_err(Refusal::trust)?
        .ok_or_else(|| Refusal::usage("whoami requires network access"))?;
    let mut signers = Signers::discover(opts.key, opts.agent_key).map_err(signer_refusal)?;
    let candidates = signers.discovered(Some(agent)).map_err(signer_refusal)?;
    let mut warnings = Vec::new();
    if let Some(data) = super::super::signer::data_home()
        && let Ok(files) = std::fs::read_dir(data.join("hirsel/recovery"))
        && files.flatten().any(|entry| {
            entry.path().extension().is_some_and(|ext| ext == "txt")
                && entry.file_type().is_ok_and(|kind| kind.is_file())
        })
    {
        warnings.push(contract::warning_recovery_on_disk());
    }
    let origins = store.registry().origins().map_err(Refusal::usage)?;
    let time = now().map_err(Refusal::internal)?;
    let mut output = BTreeMap::new();
    for (subject, source) in candidates {
        let fingerprint = rebind::fingerprint(&subject);
        let record = output.entry(fingerprint.clone()).or_insert_with(
            || json!({"kind": subject[0], "fingerprint": fingerprint, "sources": [], "scopes": []}),
        );
        let sources = record["sources"].as_array_mut().expect("signer sources");
        let first = sources.is_empty();
        sources.push(json!(source));
        if !first {
            continue;
        }
        for identity in lookup_subjects(&subject) {
            let lookup = rebind::fingerprint(&identity);
            for origin in &origins {
                let scopes = hints(agent, origin, &lookup)?;
                for Candidate { scope } in scopes {
                    let client = store
                        .registry()
                        .scope(&scope)
                        .map_err(|_| Refusal::trust("invalid scope in discovery response"))?;
                    if client.route().origin() != origin {
                        continue;
                    }
                    let head = client.release_checkpoint(time).map_err(Refusal::trust)?;
                    let binding = client
                        .scope_binding(&head, &scope)
                        .map_err(Refusal::trust)?;
                    if let Some(binding) = binding
                        && let Some(grant) = binding
                            .grants
                            .iter()
                            .find(|grant| grant.subject == identity)
                    {
                        record["scopes"].as_array_mut().expect("signer scopes").push(json!({
                        "name": scope, "origin": origin.to_string(), "generation": binding.generation.to_string(),
                        "grant": receipt::grants(std::slice::from_ref(grant), None).remove(0),
                    }));
                    }
                }
            }
        }
    }
    let rows = output.into_values().collect::<Vec<_>>();
    let mut human = rows.iter().map(Value::to_string).collect::<Vec<_>>();
    human.extend(
        warnings
            .iter()
            .map(|warning| format!("warning: {}", warning.code.as_str())),
    );
    Ok(Outcome::new(
        json!({"verb": "whoami", "origin": origins.iter().map(ToString::to_string).collect::<Vec<_>>(), "signers": rows}),
        warnings,
        human,
    ))
}

fn hints(
    agent: &ureq::Agent,
    origin: &hirsel_pkg::origin::Origin,
    fingerprint: &str,
) -> Result<Vec<Candidate>> {
    let response = agent
        .post(format!("{origin}/v1/discovery/subject_scopes"))
        .config()
        .https_only(true)
        .max_redirects(0)
        .http_status_as_error(false)
        .build()
        .header("content-type", "application/json")
        .send(json!({"fingerprint": fingerprint}).to_string())
        .map_err(|_| Refusal::retry(RefusalCode::RegistryBusy, "the Directory lookup failed", 1))?;
    let status = response.status().as_u16();
    if status == 422 {
        return Err(Refusal::refused(
            RefusalCode::RegistryInvalid,
            "the Directory could not enumerate candidate scopes for this fingerprint",
        ));
    }
    if status != 200 {
        let retry = contract::retry_after(
            response
                .headers()
                .get("retry-after")
                .and_then(|value| value.to_str().ok()),
        );
        let code = if status == 429 {
            RefusalCode::RegistryRateLimited
        } else {
            RefusalCode::RegistryBusy
        };
        return Err(Refusal::retry(
            code,
            format!("the Directory lookup returned HTTP {status}"),
            retry,
        ));
    }
    const LIMIT: usize = 1 << 20;
    let mut raw = Vec::new();
    response
        .into_body()
        .as_reader()
        .take((LIMIT + 1) as u64)
        .read_to_end(&mut raw)
        .map_err(|_| {
            Refusal::retry(
                RefusalCode::RegistryBusy,
                "could not read the Directory lookup",
                1,
            )
        })?;
    if raw.len() > LIMIT {
        return Err(Refusal::trust("oversized Directory lookup reply"));
    }
    let result: Hints = serde_json::from_slice(&raw)
        .map_err(|_| Refusal::trust("invalid Directory lookup reply"))?;
    if result.fingerprint != fingerprint {
        return Err(Refusal::trust(
            "Directory lookup returned another fingerprint",
        ));
    }
    Ok(result.scopes)
}

// A workflow token also satisfies a grant whose environment is null.
pub(super) fn lookup_subjects(subject: &Value) -> impl Iterator<Item = Value> {
    let unrestricted = (subject[0] == "oidc" && !subject[4].is_null()).then(|| {
        let mut unrestricted = subject.clone();
        unrestricted[4] = Value::Null;
        unrestricted
    });
    std::iter::once(subject.clone()).chain(unrestricted)
}
