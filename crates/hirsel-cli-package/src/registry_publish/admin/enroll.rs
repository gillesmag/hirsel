//! Standalone enrollment and recovery with the same genesis inputs as publish.

use super::super::contract::{self, Outcome, Refusal, Result};
use super::super::{
    enrollment::{self, Enrollment, Paths},
    hex, receipt,
    signer::{self, Signers},
    signer_refusal, wire,
};
use super::{AdminOptions, Receipt, ci, rebind, scope_operand};
use hirsel_envelope::RefusalCode;
use hirsel_pkg_registry::package_sources::PackageSources;
use hirsel_pkg_registry::registry_fetch::now;
use hirsel_pkg_registry::registry_verify::{Action, Grant, Role};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::path::Path;
use std::time::{Duration, Instant};

pub(super) fn enroll(operand: Option<&str>, mut opts: AdminOptions) -> Result<Receipt> {
    let scope = match (operand, opts.self_certified) {
        (None, true) => None,
        (scope, false) => Some(scope_operand(scope)?),
        (Some(_), true) => return Err(Refusal::usage("--self-certified takes no SCOPE")),
    };
    if scope.is_some_and(|scope| scope.starts_with("k.hirsel.ai/")) {
        return Err(Refusal::usage("omit SCOPE and pass --self-certified"));
    }
    let wait = opts
        .wait
        .as_deref()
        .map(hirsel_cli_args::wait_duration)
        .transpose()
        .map_err(Refusal::usage)?;
    if opts.self_certified && wait.is_some() {
        return Err(Refusal::usage(
            "a self-certifying scope needs no outside proof",
        ));
    }
    if opts.environment.is_some() && opts.workflow.is_none() {
        return Err(Refusal::usage("--environment needs --ci WORKFLOW"));
    }
    let protected = opts.no_recovery && !opts.yes && opts.owners.is_empty();
    let scratch = (opts.dry_run || protected)
        .then(tempfile::tempdir)
        .transpose()
        .map_err(Refusal::internal)?;
    let mut store = PackageSources::new(None).map_err(Refusal::internal)?;
    if let Some(scratch) = &scratch {
        store = store.with_temporary_cache(scratch.path().to_owned());
    }
    let http = store
        .transport
        .agent()
        .map_err(Refusal::trust)?
        .ok_or_else(|| Refusal::usage("enrollment needs network access"))?;
    let mut additional = Vec::new();
    for (paths, owner) in [(&opts.owners, true), (&opts.publishers, false)] {
        for path in paths {
            let subject = rebind::public_subject(path)?;
            if owner && subject[0] == "oidc" {
                return Err(Refusal::refused(
                    RefusalCode::RegistryOwnerMustBeKey,
                    "a CI workflow cannot be an owner",
                ));
            }
            let role = if owner {
                Role::Owner
            } else {
                Role::Publisher {
                    packages: None,
                    advise: false,
                }
            };
            additional.push(Grant { subject, role });
        }
    }
    if let Some(workflow) = opts.workflow.as_deref() {
        additional.push(Grant {
            subject: ci::workflow_subject(&store, workflow, opts.environment.as_deref())?,
            role: Role::Publisher {
                packages: None,
                advise: false,
            },
        });
    }
    let mut signers =
        Signers::discover(opts.key.take(), opts.agent_key.take()).map_err(signer_refusal)?;
    let (scope, genesis) = if let Some(scope) = scope {
        let client = store.registry().scope(scope).map_err(Refusal::usage)?;
        let head = client
            .release_checkpoint(now().map_err(Refusal::internal)?)
            .map_err(Refusal::trust)?;
        if client
            .scope_binding(&head, scope)
            .map_err(Refusal::trust)?
            .is_some()
        {
            return Err(Refusal::refused(
                RefusalCode::RegistryStaleGeneration,
                "the scope is already enrolled",
            ));
        }
        let origin = client.route().origin().to_string();
        let dry = opts.dry_run || protected;
        let mut genesis = Enrollment::plan_with_grants(
            &signers,
            http,
            &origin,
            scope,
            dry,
            opts.no_recovery,
            &additional,
        )?;
        if !dry && let Some(duration) = wait {
            let start = Instant::now();
            while !genesis.visible {
                let remaining = duration.saturating_sub(start.elapsed());
                if remaining.is_zero() {
                    break;
                }
                std::thread::sleep(remaining.min(Duration::from_secs(2)));
                genesis.refresh_proof(http)?;
            }
        }
        (scope.to_owned(), genesis)
    } else {
        Enrollment::self_certifying(
            &signers,
            opts.dry_run || protected,
            opts.no_recovery,
            &additional,
        )?
    };
    let client = store.registry().scope(&scope).map_err(Refusal::usage)?;
    let origin = client.route().origin().to_string();
    let intent = signer::Intent {
        origin: &origin,
        action: "enroll",
        scope: &scope,
        generation: 0,
        root: None,
        body: genesis.wire.clone(),
    };
    let digest = hex(&Sha256::digest(
        serde_json::to_vec(&intent.value()).map_err(Refusal::internal)?,
    ));
    let owners = genesis
        .grants
        .iter()
        .filter(|grant| grant.role == Role::Owner)
        .count();
    let mut warnings = rebind::warnings(&scope, &genesis.grants);
    let mut report = json!({
        "verb": "enroll", "origin": origin, "dry_run": opts.dry_run,
        "scope": {"name": scope, "generation": "1", "proof":genesis.proof,
            "grants": receipt::grants(&genesis.grants, Some(&genesis))},
        "intent_digest": format!("sha256:{digest}"),
    });
    let mut human = vec![format!("enroll {scope} on {origin}")];
    if opts.dry_run {
        report["plan"] = json!({"intent": intent.value(), "entry": "scope-bind", "log": "release", "needs_yes": owners == 1});
        human.push(format!("{}", report["plan"]));
        return Ok(Outcome::new(report, warnings, human).dry_run(true));
    }
    contract::confirm(opts.yes, owners, false)?;
    if !genesis.visible {
        return Err(genesis
            .pending()
            .field("scope", json!(scope))
            .field("grants", report["scope"]["grants"].clone()));
    }
    let signed = genesis.sign(&mut signers, &intent, Action::Publish(""), http)?;
    let metadata = json!([intent.value(), signed.subject, signed.proof, [], []]);
    let locator = wire::submit_operation(&store, &client, None, &metadata, None, &signed.proof)
        .map_err(|error| error.field("scope", json!(scope)))?;
    let head = locator.covering_head(&client)?;
    let bind = client
        .release_entry(&head, locator.index)
        .map_err(Refusal::trust)?;
    let invalid =
        || Refusal::trust("the verified scope bind differs from the authorized enrollment");
    if bind[0] != "scope-bind"
        || bind[1] != scope
        || bind[2] != genesis.wire
        || bind[5][0] != signed.subject
        || bind[5][1] != digest
    {
        return Err(invalid());
    }
    report["scope"]["proof"] =
        receipt::read_genesis_evidence(&client, &bind, &scope, &genesis.wire)?;
    report["leaf"] = json!(locator.index.to_string());
    let grant = genesis
        .grants
        .iter()
        .find(|grant| grant.subject == signed.subject)
        .ok_or_else(invalid)?;
    report["signer"] = receipt::subject(grant);
    if report["scope"]["proof"]["list"] == "login" {
        warnings.push(contract::warning_login_key_proof());
    }
    human.push(format!("logged scope bind {}", locator.index));
    human.push(format!("signer {}", signed.report));
    Ok(Outcome::new(report, warnings, human))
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
                "grants": receipt::grants(&binding.grants, None),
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
