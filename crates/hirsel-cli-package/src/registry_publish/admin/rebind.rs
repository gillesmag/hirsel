//! An owner can replace one grant without taking the next generation from input.

use super::super::contract::{self, Outcome, Refusal, Result};
use super::super::{enrollment::grant_wire, hex, receipt, signer, signer_refusal, wire};
use super::{AdminOptions, Receipt, recovery_file};
use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};
use hirsel_envelope::{Diagnostic, RefusalCode};
use hirsel_pkg::package_manifest::name::identifier;
use hirsel_pkg_registry::package_sources::PackageSources;
use hirsel_pkg_registry::registry_fetch::{Client, now};
use hirsel_pkg_registry::registry_verify::{Action, Grant, Role, ScopeBinding, valid_subject};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

pub(super) enum Edit {
    Grant(Grant),
    Revoke(String),
    Replace(Vec<Grant>),
}

pub(super) fn run(
    verb: &str,
    scope: &str,
    operand: Option<&str>,
    opts: AdminOptions,
) -> Result<Receipt> {
    let scratch = (opts.dry_run || !opts.yes)
        .then(tempfile::tempdir)
        .transpose()
        .map_err(Refusal::internal)?;
    let mut store = PackageSources::new(None).map_err(Refusal::internal)?;
    if let Some(scratch) = &scratch {
        store = store.with_temporary_cache(scratch.path().to_owned());
    }
    let client = store.registry().scope(scope).map_err(Refusal::usage)?;
    let edit = match verb {
        "grant" => {
            let role = role(&opts)?;
            let subject = grant_subject(operand, &opts, &store)?;
            Edit::Grant(Grant { subject, role })
        }
        "revoke" => Edit::Revoke(
            operand
                .ok_or_else(|| Refusal::usage("give a fingerprint or workflow to revoke"))?
                .to_owned(),
        ),
        _ => unreachable!("rebind request schema"),
    };
    let mut signers = signer::Signers::discover(opts.key.clone(), opts.agent_key.clone())
        .map_err(signer_refusal)?;
    let head = client
        .release_checkpoint(now().map_err(Refusal::internal)?)
        .map_err(Refusal::trust)?;
    let binding = client
        .scope_binding(&head, scope)
        .map_err(Refusal::trust)?
        .ok_or_else(|| {
            Refusal::refused(RefusalCode::RegistryAuthority, "the scope is unclaimed")
        })?;
    let signing_owner = signers
        .owner_for(scope, &binding.grants)
        .map_err(signer_refusal)?;
    apply(
        verb,
        scope,
        edit,
        &opts,
        &store,
        &client,
        &binding,
        signing_owner,
        &mut signers,
    )
}

#[allow(clippy::too_many_arguments)]
pub(super) fn apply(
    verb: &str,
    scope: &str,
    edit: Edit,
    options: &AdminOptions,
    store: &PackageSources,
    client: &Client<'_>,
    binding: &ScopeBinding,
    signing_owner: Grant,
    signers: &mut signer::Signers,
) -> Result<Receipt> {
    let mut grants = binding.grants.clone();
    match edit {
        Edit::Replace(next) => grants = next,
        Edit::Grant(grant) => {
            grants.retain(|held| held.subject != grant.subject);
            grants.push(grant);
        }
        Edit::Revoke(target) => {
            let find = |grant: &Grant| {
                fingerprint(&grant.subject) == target
                    || (grant.subject[0] == "oidc" && grant.subject[3] == target)
            };
            let mut matching = grants.iter().filter(|grant| find(grant));
            let removed = matching
                .next()
                .ok_or_else(|| Refusal::usage("no grant names that fingerprint or workflow"))?;
            if matching.next().is_some() {
                return Err(Refusal::usage(
                    "that workflow names multiple grants; use a fingerprint",
                ));
            }
            let subject = removed.subject.clone();
            grants.retain(|grant| grant.subject != subject);
        }
    }
    let origin = client.route().origin().to_string();
    grants.sort_by_cached_key(|grant| grant.subject.to_string());
    let warnings = warnings(scope, &grants);
    let mut report = json!({
        "verb": verb, "origin": origin, "dry_run": options.dry_run,
        "scope": scope, "generation": binding.generation.to_string(),
        "signer": receipt::subject(&signing_owner), "grants": receipt::grants(&grants, None),
    });
    let mut human = vec![format!("{verb} {scope} on {origin}")];
    if grants == binding.grants {
        report["unchanged"] = json!(true);
        human.push("the grant already matches".into());
        return Ok(Outcome::new(report, warnings, human)
            .dry_run(options.dry_run)
            .unchanged(true));
    }
    let owners = grants
        .iter()
        .filter(|grant| grant.role == Role::Owner)
        .count();
    if owners == 0 {
        return Err(Refusal::refused(
            RefusalCode::RegistryNoOwner,
            "the scope must keep at least one owner",
        ));
    }
    if grants
        .iter()
        .any(|grant| grant.role == Role::Owner && grant.subject[0] == "oidc")
    {
        return Err(Refusal::refused(
            RefusalCode::RegistryOwnerMustBeKey,
            "a CI workflow cannot be an owner",
        ));
    }
    let keeps_signer = grants.contains(&signing_owner);
    if !options.dry_run {
        contract::confirm(options.yes, owners, !keeps_signer)?;
    }
    let next = binding
        .generation
        .checked_add(1)
        .ok_or_else(|| Refusal::trust("the scope generation cannot advance"))?;
    let intent = signer::Intent {
        origin: &origin,
        action: "scope-rebind",
        scope,
        generation: binding.generation,
        root: None,
        body: grant_wire(&grants),
    };
    let digest = hex(&Sha256::digest(
        serde_json::to_vec(&intent.value()).map_err(Refusal::internal)?,
    ));
    report["intent_digest"] = json!(format!("sha256:{digest}"));
    report["next_generation"] = json!(next.to_string());
    if options.dry_run {
        report["plan"] = json!({"intent": intent.value(), "log": "release", "needs_yes": owners == 1 || !keeps_signer});
        human.push(format!("{}", report["plan"]));
    } else {
        let signed = signers
            .authorize(
                &intent,
                std::slice::from_ref(&signing_owner),
                Action::Rebind,
                store.transport.agent().map_err(Refusal::trust)?,
            )
            .map_err(signer_refusal)?;
        let metadata = json!([intent.value(), signed.subject, signed.proof, [], []]);
        let locator = wire::submit_operation(store, client, None, &metadata, None, &signed.proof)?;
        let head = locator.covering_head(client)?;
        let row = client
            .release_entry(&head, locator.index)
            .map_err(Refusal::trust)?;
        if row[0] != "scope-rebind"
            || row[1] != scope
            || row[2] != binding.generation.to_string()
            || row[3] != intent.body
            || row[5][0] != signed.subject
            || row[5][1] != digest
        {
            return Err(Refusal::trust(
                "the verified rebind differs from the authorized intent",
            ));
        }
        report["leaf"] = json!(locator.index.to_string());
        report["generation"] = json!(next.to_string());
        human.push(format!("generation {} to {next}", binding.generation));
        human.push(format!("signer {}", signed.report));
    }
    Ok(Outcome::new(report, warnings, human).dry_run(options.dry_run))
}

pub(super) fn fingerprint(subject: &Value) -> String {
    let description = signer::ssh::fingerprint(subject);
    let (_, fingerprint) = description.split_once(' ').expect("kind and fingerprint");
    fingerprint.into()
}

pub(super) fn warnings(scope: &str, grants: &[Grant]) -> Vec<Diagnostic> {
    let mut warnings = Vec::new();
    if recovery_file(scope).is_some_and(|path| path.is_file()) {
        warnings.push(contract::warning_recovery_on_disk());
    }
    if grants
        .iter()
        .any(|grant| grant.role == Role::Owner && grant.subject[0] != "ml-dsa-65")
    {
        warnings.push(contract::warning_classical_owner());
    }
    warnings
}

pub(super) fn labels(text: Option<&str>) -> Result<Option<Vec<String>>> {
    text.map(|text| {
        let mut labels: Vec<_> = text.split(',').map(str::to_owned).collect();
        if !labels.iter().all(|label| identifier(label)) {
            return Err(Refusal::usage(
                "--labels requires comma-separated package labels",
            ));
        }
        labels.sort_unstable();
        if labels.windows(2).any(|pair| pair[0] == pair[1]) {
            return Err(Refusal::usage("--labels repeats a package label"));
        }
        Ok(labels)
    })
    .transpose()
}

fn role(opts: &AdminOptions) -> Result<Role> {
    match opts.role.as_deref() {
        Some("owner") if opts.labels.is_none() && !opts.advise => Ok(Role::Owner),
        Some("owner") => Err(Refusal::usage(
            "--labels and --advise apply to a publisher grant",
        )),
        Some("publisher") => Ok(Role::Publisher {
            packages: labels(opts.labels.as_deref())?,
            advise: opts.advise,
        }),
        _ => Err(Refusal::usage(
            "grant requires --role owner or --role publisher",
        )),
    }
}

fn grant_subject(
    operand: Option<&str>,
    opts: &AdminOptions,
    store: &PackageSources,
) -> Result<Value> {
    if opts.environment.is_some() && opts.workflow.is_none() {
        return Err(Refusal::usage("--environment needs --ci WORKFLOW"));
    }
    match (operand, opts.agent.as_deref(), opts.workflow.as_deref()) {
        (Some(path), None, None) => public_subject(path),
        (None, Some(fingerprint), None) => {
            signer::agent_subject(fingerprint).map_err(signer_refusal)
        }
        (None, None, Some(workflow)) => {
            super::ci::workflow_subject(store, workflow, opts.environment.as_deref())
        }
        _ => Err(Refusal::usage(
            "give one subject as KEY, --agent FINGERPRINT or --ci WORKFLOW",
        )),
    }
}

pub(super) fn public_subject(path: &str) -> Result<Value> {
    let invalid =
        || Refusal::usage("give a file with one OpenSSH public key or one canonical subject array");
    let raw = super::read_regular(path, 64 << 10)?;
    let text = std::str::from_utf8(&raw).map_err(|_| invalid())?.trim();
    if text.starts_with('[') {
        let value: Value = serde_json::from_str(text).map_err(|_| invalid())?;
        if !valid_subject(&value) || value.to_string() != text {
            return Err(invalid());
        }
        return Ok(value);
    }
    if text.contains('\n') {
        return Err(invalid());
    }
    let mut fields = text.split_ascii_whitespace();
    let kind = fields.next().ok_or_else(invalid)?;
    let blob = fields
        .next()
        .and_then(|blob| BASE64.decode(blob).ok())
        .ok_or_else(invalid)?;
    let subject = signer::ssh::blob_subject(&blob).ok_or_else(invalid)?;
    if !matches!(
        (kind, subject[0].as_str()),
        ("ssh-ed25519", Some("ed25519")) | ("sk-ssh-ed25519@openssh.com", Some("sk-ed25519"))
    ) {
        return Err(invalid());
    }
    Ok(subject)
}
