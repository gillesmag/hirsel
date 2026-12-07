use super::{Result, enrollment::Paths, plan::Job, signer, trust, wire};
use hirsel_pkg::package_content::parse_digest;
use hirsel_pkg_registry::registry_fetch::Client;
use hirsel_pkg_registry::registry_verify::{Action, Grant, Hash, Release, ScopeBinding};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};

pub(super) fn subject(grant: &Grant) -> Value {
    let print = signer::ssh::fingerprint(&grant.subject);
    let fingerprint = print.split_once(' ').expect("fingerprint kind").1;
    json!({
        "role": signer::role_name(&grant.role),
        "kind": grant.subject[0],
        "fingerprint": fingerprint,
    })
}

pub(super) fn grants(
    grants: &[Grant],
    enrollment: Option<&super::enrollment::Enrollment>,
) -> Vec<Value> {
    grants
        .iter()
        .map(|grant| {
            let mut row = subject(grant);
            if let hirsel_pkg_registry::registry_verify::Role::Publisher { packages, advise } =
                &grant.role
            {
                row["packages"] = json!(packages);
                row["actions"] = if *advise {
                    json!(["advise", "publish"])
                } else {
                    json!(["publish"])
                };
            }
            if grant.subject[0] == "oidc" {
                for (at, field) in ["issuer", "repo_id", "workflow", "environment"]
                    .into_iter()
                    .enumerate()
                {
                    row[field] = grant.subject[at + 1].clone();
                }
            }
            if let Some(enrollment) = enrollment {
                if grant.subject == enrollment.owner_subject {
                    row["store"] = json!(enrollment.paths.owner.display().to_string());
                }
                if enrollment.recovery_subject.as_ref() == Some(&grant.subject) {
                    row["recovery"] = json!(enrollment.paths.recovery.display().to_string());
                }
            }
            row
        })
        .collect()
}

#[derive(Deserialize)]
struct LibraryFacts {
    interface: Interface,
    authority: Authority,
}

#[derive(Deserialize)]
struct Interface {
    modules: Vec<Module>,
}

#[derive(Deserialize)]
struct Module {
    items: Vec<serde::de::IgnoredAny>,
}

#[derive(Deserialize)]
struct Authority {
    reached: BTreeMap<String, Reached>,
}

#[derive(Deserialize)]
struct Reached {
    kinds: BTreeSet<String>,
}

fn card(client: &Client<'_>, release: &Release) -> Result<Value> {
    let evidence = client.evidence(release.facts(), 64 << 20).map_err(trust)?;
    let facts: LibraryFacts = serde_json::from_slice(&evidence).map_err(trust)?;
    let reach: BTreeSet<_> = facts
        .authority
        .reached
        .into_values()
        .flat_map(|row| row.kinds)
        .collect();
    let exports: usize = facts
        .interface
        .modules
        .into_iter()
        .map(|module| module.items.len())
        .sum();
    Ok(json!({"reach":reach,"exports":exports}))
}

pub(super) struct Confirmed {
    pub(super) release: Release,
    pub(super) binding: ScopeBinding,
    pub(super) receipt: Value,
    pub(super) warnings: Vec<hirsel_envelope::Diagnostic>,
}

pub(super) fn confirm(
    client: &Client<'_>,
    locator: &wire::Receipt,
    job: &Job,
    intent: &signer::Intent<'_>,
    grants_used: &[Grant],
    enrollment: Option<&super::enrollment::Enrollment>,
) -> Result<Confirmed> {
    let release = locator.verify(client, &job.id, &job.version, job.root)?;
    let first = enrollment.is_some();
    let digest = Hash::from(Sha256::digest(intent.value().to_string()));
    let generation = if first { 1 } else { intent.generation };
    if release.generation() != generation
        || release.intent_digest() != digest
        || release.min_hirsel() != job.min_hirsel
    {
        return Err(trust(
            "the verified release does not match the authorized intent",
        ));
    }
    let proof = enrollment
        .map(|enrolled| genesis_proof(client, &release, intent, &enrolled.wire))
        .transpose()?;
    let signer = recorded_signer(&release, grants_used)?;
    report(
        client,
        job,
        intent.scope,
        generation,
        release,
        signer,
        grants_used,
        enrollment,
        proof,
    )
}

/// Retrying a workspace after its initial bind uses generation one. Its first
/// member was signed at generation zero, so its immutable label refuses the
/// different digest. Authenticate that exact earlier intent before resuming.
pub(super) fn resume_genesis(
    client: &Client<'_>,
    job: &Job,
    intent: &signer::Intent<'_>,
    grants_used: &[Grant],
) -> Result<Option<Confirmed>> {
    if intent.generation != 1 {
        return Ok(None);
    }
    let time = super::now().map_err(super::Refusal::internal)?;
    let head = client
        .after_submit()
        .release_checkpoint(time)
        .map_err(trust)?;
    let hints = match client.verified_hints(&head, &job.id.name) {
        Ok(hints) => hints,
        Err(error) if error.downcast_ref::<super::TrustError>().is_some() => {
            return Err(trust(error));
        }
        Err(_) => return Ok(None),
    };
    let Some((_, release)) = hints
        .into_iter()
        .find(|(_, release)| release.version() == &job.version && release.root() == job.root)
    else {
        return Ok(None);
    };
    let Some(bind_index) = release.index().checked_sub(1) else {
        return Ok(None);
    };
    let bind = client.release_entry(&head, bind_index).map_err(trust)?;
    if bind[0] != "scope-bind"
        || bind[1] != intent.scope
        || bind[2] != super::enrollment::grant_wire(grants_used)
        || release.generation() != 1
    {
        return Ok(None);
    }
    let mut initial = intent.value();
    initial[4] = "0".into();
    initial[6][6] = bind[2].clone();
    if release.intent_digest() != Hash::from(Sha256::digest(initial.to_string())) {
        return Ok(None);
    }
    let replay = client
        .status_replay(time, Some(&|| Ok(head.clone())))
        .map_err(trust)?;
    if replay.state(job.root).is_some_and(|state| {
        matches!(
            state.disposition,
            hirsel_pkg_registry::registry_verify::status::Disposition::TakenDown { .. }
        )
    }) {
        return Ok(None);
    }
    let signer = recorded_signer(&release, grants_used)?;
    report(
        client,
        job,
        intent.scope,
        1,
        release,
        signer,
        grants_used,
        None,
        None,
    )
    .map(Some)
}

fn recorded_signer<'a>(release: &Release, grants: &'a [Grant]) -> Result<&'a Grant> {
    let (_, package) = release
        .id()
        .name
        .rsplit_once('/')
        .expect("verified scoped release");
    grants
        .iter()
        .find(|grant| grant.subject == *release.signer() && grant.permits(Action::Publish(package)))
        .ok_or_else(|| trust("the verified signer has no grant permitting the release"))
}

#[allow(clippy::too_many_arguments)]
fn report(
    client: &Client<'_>,
    job: &Job,
    scope_name: &str,
    generation: u64,
    release: Release,
    signer: &Grant,
    grants_used: &[Grant],
    enrollment: Option<&super::enrollment::Enrollment>,
    proof: Option<Value>,
) -> Result<Confirmed> {
    let origin = client.route().origin().to_string();
    let mut warnings = Vec::new();
    if Paths::for_scope(scope_name).is_some_and(|paths| paths.recovery.is_file()) {
        warnings.push(super::contract::warning_recovery_on_disk());
    }
    if proof.as_ref().is_some_and(|proof| proof["list"] == "login") {
        warnings.push(super::contract::warning_login_key_proof());
    }
    let card = card(client, &release)?;
    let mode = if client.route().preview() {
        "preview"
    } else {
        "witnessed"
    };
    let url = format!("{origin}/p/{}", job.id);
    let mut scope = json!({
        "name":scope_name,"generation":generation.to_string(),"enrolled_now":enrollment.is_some(),
        "grants":grants(grants_used, enrollment),
    });
    if let Some(proof) = proof {
        scope["proof"] = proof;
    }
    let receipt = json!({
        "verb":"publish","origin":origin,"mode":mode,
        "name":job.id.name,"version":job.version.to_string(),"root":job.root.to_string(),
        "release":release.index().to_string(),"scope":scope,"signer":subject(signer),
        "card":card,"url":url,
    });
    Ok(Confirmed {
        release,
        receipt,
        warnings,
        binding: ScopeBinding {
            generation,
            grants: grants_used.to_vec(),
        },
    })
}

fn genesis_proof(
    client: &Client<'_>,
    release: &Release,
    intent: &signer::Intent<'_>,
    grants: &Value,
) -> Result<Value> {
    let invalid = || trust("the verified genesis bind does not match the authorized intent");
    let index = release.index().checked_sub(1).ok_or_else(invalid)?;
    let bind = client
        .release_entry(release.checkpoint(), index)
        .map_err(trust)?;
    if bind[0] != "scope-bind" || bind[1] != intent.scope || bind[2] != *grants {
        return Err(invalid());
    }
    read_genesis_evidence(client, &bind, intent.scope, grants)
}

pub(super) fn read_genesis_evidence(
    client: &Client<'_>,
    bind: &Value,
    scope: &str,
    grants: &Value,
) -> Result<Value> {
    let invalid = || trust("the verified genesis evidence does not match the authorized intent");
    if bind[0] != "scope-bind" || bind[1] != scope || bind[2] != *grants {
        return Err(invalid());
    }
    let digest = bind[3]
        .as_str()
        .and_then(parse_digest)
        .ok_or_else(invalid)?;
    let bytes = client.evidence(digest, 1 << 20).map_err(trust)?;
    let (channel, list, account, claim, _fetches): (
        String,
        Value,
        Value,
        Value,
        Vec<serde::de::IgnoredAny>,
    ) = serde_json::from_slice(&bytes).map_err(trust)?;
    if claim
        != json!([
            "hirsel-enroll-v1",
            client.route().origin().to_string(),
            scope,
            grants
        ])
    {
        return Err(invalid());
    }
    let account = if matches!(channel.as_str(), "forge-org" | "forge-bio" | "forge-keys") {
        let [kind, base, id] = account.as_array().map(Vec::as_slice).ok_or_else(invalid)? else {
            return Err(invalid());
        };
        let base = base.as_str().ok_or_else(invalid)?;
        let id = id
            .as_str()
            .and_then(super::decimal)
            .filter(|id| *id != 0)
            .ok_or_else(invalid)?;
        if !matches!(kind.as_str(), Some("github" | "gitlab" | "forgejo"))
            || !base.starts_with("https://")
            || base.contains('@')
        {
            return Err(invalid());
        }
        json!([kind, base, id.to_string()])
    } else {
        if !account.is_null() || !matches!(channel.as_str(), "dns" | "https" | "self-certified") {
            return Err(invalid());
        }
        Value::Null
    };
    if (channel == "forge-keys" && !matches!(list.as_str(), Some("signing" | "login")))
        || (channel != "forge-keys" && !list.is_null())
    {
        return Err(invalid());
    }
    Ok(json!({"channel":channel,"list":list,"account":account}))
}
