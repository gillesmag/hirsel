//! Explicit genesis: validate and preview an exact grant set before making it durable.

use super::super::contract::{self, Outcome, Refusal, Result};
use super::super::{
    enrollment::{self, NewKeys, Paths, Prepared, proof::Channel},
    hex, receipt,
    signer::{self, Signers},
    signer_refusal, wire,
};
use super::{AdminOptions, Receipt, ci, rebind, scope_operand};
use hirsel_envelope::{ExitClass, RefusalCode};
use hirsel_pkg_registry::package_sources::PackageSources;
use hirsel_pkg_registry::registry_fetch::{Client, now};
use hirsel_pkg_registry::registry_verify::{Action, Grant, Role, valid_subject};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::path::Path;
use std::time::{Duration, Instant};

pub(super) fn enroll(operand: Option<&str>, mut opts: AdminOptions) -> Result<Receipt> {
    let resume = opts.resume.is_some();
    let named = match (operand, opts.self_certified, opts.resume.as_deref()) {
        (None, false, Some(scope)) => Some(scope_operand(Some(scope))?),
        (None, true, None) => None,
        (scope, false, None) => Some(scope_operand(scope)?),
        _ => {
            return Err(Refusal::usage(
                "choose SCOPE, `--self-certified` or `--resume SCOPE`",
            ));
        }
    };
    let self_certified =
        opts.self_certified || named.is_some_and(|s| s.starts_with("k.hirsel.ai/"));
    if !resume && !opts.self_certified && self_certified {
        return Err(Refusal::usage(
            "use `--self-certified` or `--resume SCOPE` for a self-certified scope",
        ));
    }
    if resume
        && (!opts.owners.is_empty()
            || !opts.publishers.is_empty()
            || opts.workflow.is_some()
            || opts.environment.is_some()
            || opts.generate_owner
            || opts.generate_recovery)
    {
        return Err(Refusal::usage(
            "`--resume` uses the prepared grants; do not pass governance or generation options",
        ));
    }
    if !resume && opts.owners.is_empty() && !opts.generate_owner {
        return Err(Refusal::usage(
            "enrollment needs `--owner KEY` or `--generate-owner`; recovery is an additional owner",
        ));
    }
    if opts.environment.is_some() && opts.workflow.is_none() {
        return Err(Refusal::usage("`--environment` needs `--ci WORKFLOW`"));
    }
    let wait = opts
        .wait
        .as_deref()
        .map(hirsel_cli_args::wait_duration)
        .transpose()
        .map_err(Refusal::usage)?;
    if self_certified && wait.is_some() {
        return Err(Refusal::usage(
            "a self-certified scope needs no outside proof",
        ));
    }
    let scratch = opts
        .dry_run
        .then(tempfile::tempdir)
        .transpose()
        .map_err(Refusal::internal)?;
    let mut store = PackageSources::new(None).map_err(Refusal::internal)?;
    if let Some(scratch) = &scratch {
        store = store.with_temporary_cache(scratch.path().to_owned());
    }

    let prior = named
        .and_then(Paths::for_scope)
        .map(|paths| paths.prepared())
        .transpose()?
        .flatten();
    if resume && prior.is_none() {
        return Err(Refusal::usage(
            "no prepared enrollment was found for that scope in the key home",
        ));
    }
    let new_keys = NewKeys::generate(
        prior.is_none() && opts.generate_owner,
        prior.is_none() && opts.generate_recovery,
    )?;
    let mut requested = Vec::new();
    if !resume {
        requested = explicit_grants(&store, &opts)?;
        for (ask, held, staged) in [
            (
                opts.generate_owner,
                prior.as_ref().and_then(|p| p.owner.as_ref()),
                new_keys.owner.as_ref(),
            ),
            (
                opts.generate_recovery,
                prior.as_ref().and_then(|p| p.recovery.as_ref()),
                new_keys.recovery.as_ref(),
            ),
        ] {
            if ask != (held.is_some() || staged.is_some()) {
                return Err(different_plan(named.expect("prepared scope")));
            }
            if let Some(subject) = held.cloned().or_else(|| staged.map(|key| key.subject())) {
                requested.push(Grant {
                    subject,
                    role: Role::Owner,
                });
            }
        }
        enrollment::canonicalize(&mut requested)?;
    }
    let scope = named
        .map(str::to_owned)
        .unwrap_or_else(|| enrollment::self_certified(&enrollment::grant_wire(&requested)));
    let paths = Paths::for_scope(&scope);
    let client = store
        .registry()
        .scope(&scope)
        .map_err(Refusal::usage)?
        .after_submit();
    let had_prior = prior.is_some();
    let plan = prior
        .unwrap_or_else(|| Prepared::new(scope.clone(), client.route(), &requested, &new_keys));
    let grants = plan.verify(&scope, client.route())?;
    if !resume && requested != grants {
        return Err(different_plan(&scope));
    }
    let intent = plan.intent();
    let digest = hex(&Sha256::digest(intent.value().to_string()));
    let mut report = json!({
        "verb": "enroll", "origin": intent.origin, "dry_run": opts.dry_run,
        "scope": {"name": scope, "generation": "1", "grants": plan.grants_report(&grants, paths.as_ref())},
        "intent_digest": format!("sha256:{digest}"),
    });
    let mut human = vec![format!("enroll {scope} on {}", intent.origin)];
    let head = client
        .release_checkpoint(now().map_err(Refusal::internal)?)
        .map_err(Refusal::trust)?;
    let history = client
        .scope_history(&head, &scope)
        .map_err(Refusal::trust)?;
    if let Some(first) = history.changes.first() {
        let bind = client
            .release_entry(&head, first.index)
            .map_err(Refusal::trust)?;
        if bind[2] != intent.body || bind[5][1] != digest {
            return Err(Refusal::refused(
                RefusalCode::RegistryStaleGeneration,
                "the scope is already enrolled with a different genesis intent",
            ));
        }
        let warnings = finish(
            &client,
            &intent,
            &digest,
            &grants,
            first.index,
            &bind,
            &mut report,
        )?;
        report["recovered_receipt"] = json!(true);
        human.push(format!("verified existing scope bind {}", first.index));
        return Ok(Outcome::new(report, warnings, human)
            .unchanged(true)
            .dry_run(opts.dry_run));
    }
    let owners = grants
        .iter()
        .filter(|grant| grant.role == Role::Owner)
        .count();
    if !opts.dry_run {
        contract::confirm(opts.yes, owners, false)?;
    }
    let http = store
        .transport
        .agent()
        .map_err(Refusal::trust)?
        .ok_or_else(|| Refusal::usage("enrollment needs network access"))?;
    let mut signers =
        Signers::discover(opts.key.take(), opts.agent_key.take()).map_err(signer_refusal)?;
    if had_prior {
        plan.load_signers(paths.as_ref().expect("prepared key home"), &mut signers)?;
    }
    let staged = if had_prior { None } else { Some(&plan) };
    let candidates = signers
        .enrollment_candidates(
            &intent,
            &grants,
            staged
                .into_iter()
                .flat_map(|p| p.owner.iter().chain(&p.recovery)),
            http,
        )
        .map_err(signer_refusal)?;
    let eligible = candidates
        .iter()
        .filter(|grant| matches!(grant.subject[0].as_str(), Some("ed25519" | "sk-ed25519")))
        .map(|grant| grant.subject.clone())
        .collect::<Vec<_>>();
    let check_proof = || -> Result<_> {
        if self_certified {
            return Ok((json!({"channel": "self-certified"}), true, None));
        }
        let channel = Channel::find(http, &scope, &eligible)?;
        let (proof, visible) = channel.verify_line(http, &plan.line())?;
        Ok((proof, visible, channel.signer().cloned()))
    };
    let (mut proof, mut visible, mut proof_signer) = check_proof()?;
    if opts.dry_run {
        if new_keys.any() {
            report["intent_digest"] = Value::Null;
            if opts.self_certified {
                report["scope"]["name"] = Value::Null;
                human[0] = format!("plan a self-certified scope on {}", intent.origin);
            }
            let mut rows = receipt::grants(
                &requested
                    .iter()
                    .filter(|g| {
                        Some(&g.subject) != plan.owner.as_ref()
                            && Some(&g.subject) != plan.recovery.as_ref()
                    })
                    .cloned()
                    .collect::<Vec<_>>(),
            );
            if opts.generate_owner {
                rows.push(json!({"role":"owner", "kind":"ml-dsa-65", "generate":"owner"}));
            }
            if opts.generate_recovery {
                rows.push(json!({"role":"owner", "kind":"ml-dsa-65", "generate":"recovery"}));
            }
            report["scope"]["grants"] = json!(rows);
            proof = json!({"channel": proof["channel"], "requires_prepared_keys": true});
        } else {
            report["plan"]["intent"] = intent.value();
            proof["visible"] = json!(visible);
        }
        report["scope"]["proof"] = proof;
        report["plan"]["entry"] = json!("scope-bind");
        report["plan"]["log"] = json!("release");
        report["plan"]["needs_yes"] = json!(owners == 1 && !opts.yes);
        human.push(report.to_string());
        return Ok(Outcome::new(report, rebind::warnings(&scope, &grants), human).dry_run(true));
    }
    let paths = paths.as_ref().ok_or_else(|| {
        Refusal::usage("preparing enrollment needs an absolute `XDG_DATA_HOME` or `HOME`")
    })?;
    if !had_prior {
        paths.prepare(&plan, &new_keys)?;
        plan.load_signers(paths, &mut signers)?;
    }
    let resume = format!(
        "hirsel registry enroll --resume {scope}{}",
        if owners == 1 { " --yes" } else { "" }
    );
    let retry = |error: Refusal| {
        error
            .field("scope", json!(scope))
            .field("next", json!(resume))
    };
    if let Some(duration) = wait {
        let start = Instant::now();
        while !visible {
            let remaining = duration.saturating_sub(start.elapsed());
            if remaining.is_zero() {
                break;
            }
            std::thread::sleep(remaining.min(Duration::from_secs(2)));
            (proof, visible, proof_signer) = check_proof().map_err(retry)?;
        }
    }
    if !visible {
        return Err(retry(Refusal::new(ExitClass::Pending, RefusalCode::RegistryPendingProof,
            "publish the exact enrollment line using the proof instructions, then resume this enrollment")
            .field("proof", proof).field("grants", report["scope"]["grants"].clone())));
    }
    let grant = candidates
        .into_iter()
        .filter(|grant| {
            proof_signer
                .as_ref()
                .is_none_or(|subject| grant.subject == *subject)
        })
        .min_by_key(|grant| signer::rank(grant))
        .expect("proof selects an eligible signer");
    let signed = signers
        .authorize(
            &intent,
            std::slice::from_ref(grant),
            Action::Enroll,
            Some(http),
        )
        .map_err(signer_refusal)
        .map_err(retry)?;
    let metadata = json!([intent.value(), signed.subject, signed.proof, [], []]);
    let locator = wire::submit_operation(&store, &client, None, &metadata, None, &signed.proof)
        .map_err(retry)?;
    let head = locator.covering_head(&client).map_err(retry)?;
    let bind = client
        .release_entry(&head, locator.index)
        .map_err(Refusal::trust)
        .map_err(retry)?;
    if bind[5][0] != signed.subject {
        return Err(retry(Refusal::trust(
            "the verified scope bind differs from the signed enrollment",
        )));
    }
    let warnings = finish(
        &client,
        &intent,
        &digest,
        &grants,
        locator.index,
        &bind,
        &mut report,
    )
    .map_err(retry)?;
    human.push(format!("logged scope bind {}", locator.index));
    human.push(format!("signer {}", signed.report));
    for grant in report["scope"]["grants"].as_array().expect("grant report") {
        for (field, name) in [
            ("store", "owner key"),
            ("recovery", "recovery code (move offline)"),
        ] {
            if let Some(path) = grant[field].as_str() {
                human.push(format!("{name}: {path}"));
            }
        }
    }
    Ok(Outcome::new(report, warnings, human))
}

fn explicit_grants(store: &PackageSources, opts: &AdminOptions) -> Result<Vec<Grant>> {
    let mut grants = Vec::new();
    for path in &opts.owners {
        grants.push(Grant {
            subject: rebind::public_subject(path)?,
            role: Role::Owner,
        });
    }
    for path in &opts.publishers {
        let subject = rebind::public_subject(path)?;
        if subject[0] == "oidc" {
            return Err(Refusal::usage(
                "`--publisher` needs a public key; use `--ci WORKFLOW` for a CI publisher",
            ));
        }
        grants.push(Grant {
            subject,
            role: enrollment::publisher(),
        });
    }
    if let Some(workflow) = opts.workflow.as_deref() {
        let subject = ci::workflow_subject(store, workflow, opts.environment.as_deref())?;
        if !valid_subject(&subject) {
            return Err(Refusal::usage("invalid CI publisher subject"));
        }
        grants.push(Grant {
            subject,
            role: enrollment::publisher(),
        });
    }
    Ok(grants)
}

fn different_plan(scope: &str) -> Refusal {
    Refusal::refused(
        RefusalCode::RegistryEnrollmentRefused,
        "the requested grants differ from the prepared enrollment; they cannot reuse its proof",
    )
    .field(
        "next",
        json!(format!("hirsel registry enroll --resume {scope}")),
    )
}

fn finish(
    client: &Client<'_>,
    intent: &signer::Intent<'_>,
    digest: &str,
    grants: &[Grant],
    index: u64,
    bind: &Value,
    report: &mut Value,
) -> Result<Vec<hirsel_envelope::Diagnostic>> {
    let invalid =
        || Refusal::trust("the verified scope bind differs from the authorized enrollment");
    if bind[0] != "scope-bind"
        || bind[1] != intent.scope
        || bind[2] != intent.body
        || bind[5][1] != digest
    {
        return Err(invalid());
    }
    let grant = grants
        .iter()
        .find(|grant| grant.subject == bind[5][0])
        .ok_or_else(invalid)?;
    report["scope"]["proof"] =
        receipt::read_genesis_evidence(client, bind, intent.scope, &intent.body)?;
    report["leaf"] = json!(index.to_string());
    report["signer"] = receipt::subject(grant);
    let mut warnings = rebind::warnings(intent.scope, grants);
    if report["scope"]["proof"]["list"] == "login" {
        warnings.push(contract::warning_login_key_proof());
    }
    Ok(warnings)
}

pub(super) fn recover(operand: Option<&str>, opts: AdminOptions) -> Result<Receipt> {
    let scope = scope_operand(operand)?;
    let code = opts
        .code_file
        .as_deref()
        .ok_or_else(|| Refusal::usage("recover requires --code-file PATH"))?;
    let paths = Paths::for_scope(scope)
        .ok_or_else(|| Refusal::usage("recovery needs an absolute XDG_DATA_HOME or HOME"))?;
    if paths.owner.symlink_metadata().is_ok() {
        return Err(
            Refusal::usage("the key store already holds a key for this scope")
                .field("store", json!(paths.owner.display().to_string())),
        );
    }
    let recovery = enrollment::recovery_key(Path::new(code))?;
    let subject = recovery.subject();
    let mut signers = Signers::recovery(recovery, code.into());
    let scratch = (opts.dry_run || !opts.yes)
        .then(tempfile::tempdir)
        .transpose()
        .map_err(Refusal::internal)?;
    let mut store = PackageSources::new(None).map_err(Refusal::internal)?;
    if let Some(scratch) = &scratch {
        store = store.with_temporary_cache(scratch.path().to_owned());
    }
    let client = store.registry().scope(scope).map_err(Refusal::usage)?;
    let head = client
        .release_checkpoint(now().map_err(Refusal::internal)?)
        .map_err(Refusal::trust)?;
    let binding = client
        .scope_binding(&head, scope)
        .map_err(Refusal::trust)?
        .ok_or_else(|| {
            Refusal::refused(RefusalCode::RegistryAuthority, "the scope is unclaimed")
        })?;
    let owner = binding
        .grants
        .iter()
        .find(|grant| grant.role == Role::Owner && grant.subject == subject)
        .cloned();
    // A previous attempt can commit the new grant and lose its HTTP receipt.
    // The pending key survives that failure. Only install it if the log shows
    // this recovery signer actually made the requested rebind.
    if let Some(pending) = paths.pending_recovery_subject()? {
        let history = client.scope_history(&head, scope).map_err(Refusal::trust)?;
        let latest = history
            .changes
            .last()
            .ok_or_else(|| Refusal::trust("missing scope binding"))?;
        let row = client
            .release_entry(&head, latest.index)
            .map_err(Refusal::trust)?;
        let holds_pending = binding
            .grants
            .iter()
            .any(|grant| grant.subject == pending && grant.role == Role::Owner);
        let revoked = opts.revoke.iter().all(|target| {
            binding
                .grants
                .iter()
                .all(|grant| rebind::fingerprint(&grant.subject) != *target)
        });
        if row[0] == "scope-rebind" && row[5][0] == subject && holds_pending && revoked {
            let new_owner = paths.recovery_owner(opts.dry_run)?;
            if new_owner.key.subject() != pending {
                return Err(Refusal::trust("the pending recovery key has changed"));
            }
            new_owner.install()?;
            let report = json!({
                "verb": "recover", "origin": client.route().origin().to_string(),
                "scope": scope, "generation": binding.generation.to_string(), "store": paths.owner.display().to_string(),
                "leaf": latest.index.to_string(), "dry_run": opts.dry_run,
                "grants": receipt::grants(&binding.grants),
                "signer": receipt::subject(&Grant { subject, role: Role::Owner }),
                "recovered_receipt": true,
            });
            return Ok(Outcome::new(
                report,
                rebind::warnings(scope, &binding.grants),
                vec![format!(
                    "recovered {scope} at generation {}",
                    binding.generation
                )],
            )
            .dry_run(opts.dry_run));
        }
    }
    let owner = owner.ok_or_else(|| {
        Refusal::refused(
            RefusalCode::RegistryRole,
            "the recovery code does not hold an owner grant",
        )
    })?;
    let mut grants = binding.grants.clone();
    for fingerprint in &opts.revoke {
        let Some(index) = grants
            .iter()
            .position(|grant| rebind::fingerprint(&grant.subject) == *fingerprint)
        else {
            return Err(Refusal::usage(
                "--revoke must name a current grant by fingerprint",
            ));
        };
        grants.remove(index);
    }
    if !opts.dry_run {
        let owners = grants
            .iter()
            .filter(|grant| grant.role == Role::Owner)
            .count()
            + 1;
        contract::confirm(opts.yes, owners, !grants.contains(&owner))?;
    }
    let new_owner = paths.recovery_owner(opts.dry_run)?;
    grants.push(Grant {
        subject: new_owner.key.subject(),
        role: Role::Owner,
    });
    let mut out = rebind::apply(
        "recover",
        scope,
        rebind::Edit::Replace(grants),
        &opts,
        &store,
        &client,
        &binding,
        owner,
        &mut signers,
    )?;
    new_owner
        .install()
        .map_err(|error| error.field("grant", out.result.clone()))?;
    out.result["store"] = json!(paths.owner.display().to_string());
    out.human
        .push(format!("new owner key {}", paths.owner.display()));
    Ok(out)
}
