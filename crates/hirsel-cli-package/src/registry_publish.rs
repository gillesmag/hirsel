//! Submit releases to the registry's authenticated release log.

use contract::{Outcome, Refusal, Result};
use hirsel_cli_args::{PublishOption, Request};
use hirsel_envelope::RefusalCode;
use hirsel_pkg::package_content::Id;
use hirsel_pkg::package_manifest::name::scoped;
use hirsel_pkg::package_workspace::Workspace;
use hirsel_pkg_registry::package_resolve::Resolution;
use hirsel_pkg_registry::package_sources::PackageSources;
use hirsel_pkg_registry::registry_fetch::now;
use hirsel_pkg_registry::registry_verify::{
    Action, Error as TrustError, Grant, Release, ScopeBinding, decimal,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

pub mod admin;
pub mod contract;
mod enrollment;
pub mod keygen;
mod plan;
mod preflight;
mod receipt;
mod signer;
mod wire;

#[cfg(test)]
mod laws;

type Failure = Box<dyn std::error::Error>;
const METADATA_LIMIT: usize = 1 << 20;

#[derive(Default)]
struct Options {
    workspace: bool,
    dry_run: bool,
    no_recovery: bool,
    yes: bool,
    source_commit: Option<String>,
    package_store: Option<PathBuf>,
    libraries: Option<String>,
    key: Option<String>,
    agent_key: Option<String>,
}

impl Options {
    fn read(options: Vec<PublishOption>) -> Result<Self> {
        use PublishOption::*;
        let mut opts = Self::default();
        for option in options {
            match option {
                PublishWorkspace => opts.workspace = true,
                RegistryDryRun => opts.dry_run = true,
                RegistryYes => opts.yes = true,
                PublishNoRecovery => opts.no_recovery = true,
                PublishSourceCommit(value) => {
                    if !matches!(value.len(), 40 | 64)
                        || !value
                            .bytes()
                            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
                    {
                        return Err(Refusal::usage(
                            "--source-commit requires a lowercase 40- or 64-digit Git object name",
                        ));
                    }
                    opts.source_commit = Some(value);
                }
                PackageStore(value) => opts.package_store = Some(value.into()),
                Libraries(value) => opts.libraries = Some(value),
                SignerKey(value) => opts.key = Some(value),
                SignerAgentKey(value) => opts.agent_key = Some(value),
                Json => (),
            }
        }
        Ok(opts)
    }
}

fn hex(bytes: &[u8]) -> String {
    hirsel_core_ids::hex::encode(bytes)
}

fn trust(error: impl std::fmt::Display) -> Refusal {
    Refusal::trust(error)
}

fn check_refusal(error: Failure) -> Refusal {
    if error.downcast_ref::<TrustError>().is_some() {
        return trust(error);
    }
    Refusal::refused(RefusalCode::RegistryCheckFailed, error)
}

fn signer_refusal(error: Failure) -> Refusal {
    match error.downcast::<Refusal>() {
        Ok(refusal) => *refusal,
        Err(error) => Refusal::refused(RefusalCode::RegistryAuthority, error),
    }
}

pub fn run(
    request: Request<PublishOption>,
    check: impl Fn(&Resolution, &Id, Option<&str>, Option<&Path>) -> Result<()>,
    prove_minimum: impl Fn(
        &Path,
        &Id,
        hirsel_pkg::package_content::Root,
        &hirsel_pkg::package_store::Libraries,
    ) -> std::result::Result<(), Failure>,
) -> Result<Outcome> {
    let mut options = Options::read(request.options)?;
    let dir = Path::new(request.positional.as_deref().unwrap_or("."));
    let workspace = Workspace::discover_for(dir, !options.workspace)
        .map_err(|error| Refusal::refused(RefusalCode::RegistryCheckFailed, error))?
        .ok_or_else(|| Refusal::usage(format!("{} has no workspace manifest", dir.display())))?
        .with_library_root(options.libraries.as_deref().map(Path::new));
    let order = plan::order(&workspace, options.workspace).map_err(check_refusal)?;
    preflight::local_sources(&workspace, &order).map_err(check_refusal)?;
    let scratch = (options.dry_run || options.no_recovery && !options.yes)
        .then(tempfile::tempdir)
        .transpose()
        .map_err(Refusal::internal)?;
    let mut store = PackageSources::new(options.package_store.take()).map_err(Refusal::usage)?;
    if let Some(scratch) = &scratch {
        store = store.with_temporary_cache(scratch.path().join("packages"));
    }
    let mut descriptions = BTreeMap::new();
    for id in &order {
        let member = &workspace.members[id];
        if !scoped(&id.name) {
            return Err(Refusal::refused(
                RefusalCode::RegistryCheckFailed,
                format!(
                    "{}: {id} needs a scoped package name to publish",
                    member.manifest_path.display()
                ),
            ));
        }
        member
            .check_pins()
            .map_err(|error| Refusal::refused(RefusalCode::RegistryCheckFailed, error))?;
        if options.workspace || workspace.member.as_ref() == Some(id) {
            descriptions.insert(
                id.clone(),
                member.package.description.clone().unwrap_or_default(),
            );
            store
                .registry()
                .package(&id.name, None)
                .map_err(Refusal::usage)?;
        }
    }
    let (jobs, mut frames, mut history, store) = {
        let history = preflight::declared(&workspace, &order, options.workspace, &store)
            .map_err(check_refusal)?;
        let mut resolution = Resolution::resolve(workspace, store, false).map_err(check_refusal)?;
        for id in &order {
            check(
                &resolution,
                id,
                options.libraries.as_deref(),
                scratch.as_ref().map(tempfile::TempDir::path),
            )?;
        }
        let (jobs, frames, history) = plan::prepare(
            &mut resolution,
            order,
            options.workspace,
            history,
            prove_minimum,
        )
        .map_err(check_refusal)?;
        (jobs, frames, history, resolution.store)
    };
    let mut signers = signer::Signers::discover(options.key.take(), options.agent_key.take())
        .map_err(Refusal::usage)?;
    let mut bindings = BTreeMap::new();
    for job in &jobs {
        let client = store
            .registry()
            .package(&job.id.name, None)
            .map_err(Refusal::usage)?;
        let route = client.route();
        let scope = scope_name(&job.id);
        let key = (route.origin().to_string(), route.trust_digest(), scope);
        if let std::collections::btree_map::Entry::Vacant(entry) = bindings.entry(key) {
            let time = now().map_err(Refusal::internal)?;
            let head = client.release_checkpoint(time).map_err(trust)?;
            let binding = client.scope_binding(&head, scope).map_err(trust)?;
            if binding.is_none() && options.no_recovery {
                contract::confirm(options.yes, 1, false).map_err(|error| {
                    error
                        .field("scope", json!(scope))
                        .field("generation", json!("0"))
                })?;
            }
            entry.insert(binding);
        }
    }

    let mut receipts = Vec::new();
    let mut warnings = Vec::new();
    let mut human = Vec::new();
    for (index, job) in jobs.iter().enumerate() {
        let client = store
            .registry()
            .package(&job.id.name, None)
            .map_err(Refusal::usage)?;
        let route = client.route();
        let origin = route.origin().to_string();
        let scope = scope_name(&job.id);
        let key = (origin.clone(), route.trust_digest(), scope);
        let binding = bindings.get_mut(&key).expect("preflight scope");
        let generation = binding.as_ref().map_or(0, |binding| binding.generation);
        let result = publish_member(
            &mut Publication {
                client: &client,
                store: &store,
                signers: &mut signers,
                options: &options,
                history: &mut history,
                frames: &mut frames,
                binding,
            },
            job,
            &descriptions[&job.id],
            &origin,
        );
        let member_out = result.map_err(|error| {
            let error = error
                .field("scope", json!(scope))
                .field("generation", json!(generation.to_string()));
            if options.workspace {
                error
                    .field("committed", json!(members(&jobs[..index])))
                    .field("failed", json!(job.id.to_string()))
                    .field("unattempted", json!(members(&jobs[index + 1..])))
            } else {
                error
            }
        })?;
        receipts.push(member_out.result);
        warnings.extend(member_out.warnings);
        human.extend(member_out.human);
    }
    let value = if options.workspace {
        let origins: BTreeSet<_> = receipts
            .iter()
            .filter_map(|row| row["origin"].as_str())
            .collect();
        json!({
            "verb":"publish","dry_run":options.dry_run,
            "origin":if origins.len() == 1 { origins.first().copied() } else { None },
            "members":receipts,
        })
    } else {
        receipts.pop().expect("one selected package")
    };
    Ok(Outcome::new(value, warnings, human).dry_run(options.dry_run))
}

fn scope_name(id: &Id) -> &str {
    id.name.rsplit_once('/').expect("scoped member").0
}

struct Publication<'a, 'route> {
    client: &'a hirsel_pkg_registry::registry_fetch::Client<'route>,
    store: &'a PackageSources,
    signers: &'a mut signer::Signers,
    options: &'a Options,
    history: &'a mut BTreeMap<hirsel_pkg::package_content::Root, Release>,
    frames: &'a mut wire::Frames,
    binding: &'a mut Option<ScopeBinding>,
}

fn publish_member(
    publication: &mut Publication<'_, '_>,
    job: &plan::Job,
    description: &str,
    origin: &str,
) -> Result<Outcome> {
    let (scope, name) = job.id.name.rsplit_once('/').expect("scoped member");
    let options = publication.options;
    let http = publication
        .store
        .transport
        .agent()
        .map_err(Refusal::trust)?
        .ok_or_else(|| Refusal::usage("registry publication needs network access"))?;
    let enrollment = if publication.binding.is_none() {
        Some(enrollment::Enrollment::plan(
            publication.signers,
            http,
            origin,
            scope,
            options.dry_run,
            options.no_recovery,
        )?)
    } else {
        None
    };
    let root = hex(&job.root.0);
    let intent = signer::Intent {
        origin,
        action: "publish",
        scope,
        generation: publication
            .binding
            .as_ref()
            .map_or(0, |binding| binding.generation),
        root: Some(&root),
        body: json!([
            "publish-v4",
            job.id.to_string(),
            job.version.to_string(),
            job.min_hirsel.to_string(),
            description,
            options.source_commit,
            enrollment.as_ref().map(|plan| &plan.wire),
            job.ceilings,
            job.docs.as_ref().map(|docs| docs.digest().to_string()),
        ]),
    };
    let grants = publication
        .binding
        .as_ref()
        .map(|binding| &binding.grants)
        .or_else(|| enrollment.as_ref().map(|plan| &plan.grants))
        .expect("current or initial grants");
    if options.dry_run {
        let (receipt, warnings) = dry_plan(&intent, job, grants, enrollment.as_ref());
        if let Some(enrollment) = enrollment {
            *publication.binding = Some(ScopeBinding {
                generation: 1,
                grants: enrollment.grants,
            });
        }
        let human = vec![format!("plan {receipt}")];
        return Ok(Outcome::new(receipt, warnings, human).dry_run(true));
    }
    let signed = if let Some(enrollment) = &enrollment {
        if !enrollment.visible {
            return Err(enrollment.pending());
        }
        enrollment.sign(publication.signers, &intent, Action::Publish(name), http)?
    } else {
        publication
            .signers
            .authorize(&intent, grants, Action::Publish(name), Some(http))
            .map_err(signer_refusal)?
    };
    eprintln!("publish: {} signed by {}", job.id, signed.report);
    let children = job
        .logged
        .iter()
        .map(|root| {
            publication
                .history
                .get(root)
                .map(release_hint)
                .ok_or_else(|| {
                    Refusal::internal(format!("{root}: child release was not confirmed"))
                })
        })
        .collect::<Result<Vec<_>>>()?;
    let metadata = json!([
        intent.value(),
        signed.subject,
        signed.proof,
        job.frames
            .iter()
            .map(|root| hex(&root.0))
            .collect::<Vec<_>>(),
        children,
    ]);
    let confirmed = match wire::submit(
        publication.store,
        publication.client,
        job.root,
        &metadata,
        (&job.frames, publication.frames),
        job.docs.as_ref(),
        &signed.proof,
    ) {
        Ok(locator) => receipt::confirm(
            publication.client,
            &locator,
            job,
            &intent,
            grants,
            enrollment.as_ref(),
        )?,
        Err(error) if error.code() == RefusalCode::RegistryLabelConflict => {
            receipt::resume_genesis(publication.client, job, &intent, grants)?.ok_or(error)?
        }
        Err(error) => return Err(error),
    };
    publication.history.insert(job.root, confirmed.release);
    *publication.binding = Some(confirmed.binding);
    let mut lines = vec![format!(
        "{} {} {} (release #{}) {}",
        job.id,
        job.version,
        job.root,
        confirmed.receipt["release"]
            .as_str()
            .expect("release index"),
        confirmed.receipt["url"].as_str().expect("Directory URL")
    )];
    if confirmed.receipt["scope"]["enrolled_now"] == true {
        let scope = &confirmed.receipt["scope"];
        lines.insert(
            0,
            format!(
                "enrolled {} generation {}",
                intent.scope,
                scope["generation"].as_str().expect("scope generation")
            ),
        );
        for grant in scope["grants"].as_array().expect("grants") {
            if let Some(path) = grant["recovery"].as_str() {
                lines.push(format!(
                    "recovery {} → {path}",
                    grant["fingerprint"].as_str().unwrap()
                ));
            } else if let Some(path) = grant["store"].as_str() {
                lines.push(format!(
                    "owner {} → {path}",
                    grant["fingerprint"].as_str().unwrap()
                ));
            }
        }
    }
    for warning in &confirmed.warnings {
        lines.push(format!("warning: {}", warning.code.as_str()));
    }
    Ok(Outcome::new(confirmed.receipt, confirmed.warnings, lines))
}

fn dry_plan(
    intent: &signer::Intent<'_>,
    job: &plan::Job,
    grants: &[Grant],
    enrollment: Option<&enrollment::Enrollment>,
) -> (Value, Vec<hirsel_envelope::Diagnostic>) {
    let mut entries = Vec::new();
    if enrollment.is_some() {
        entries.push(json!({"entry":"scope-bind","scope":intent.scope,"generation":"1"}));
    }
    entries.push(json!({"entry":"release","identity":job.id.to_string(),
        "version":job.version.to_string(),"root":job.root.to_string()}));
    let mut warnings = Vec::new();
    if enrollment::Paths::for_scope(intent.scope).is_some_and(|paths| paths.recovery.is_file()) {
        warnings.push(contract::warning_recovery_on_disk());
    }
    let value = json!({
        "verb":"publish","dry_run":true,"origin":intent.origin,
        "name":job.id.name,"version":job.version.to_string(),"root":job.root.to_string(),
        "scope":{"name":intent.scope,"generation":intent.generation.to_string(),
            "grants":receipt::grants(grants, enrollment)},
        "intent_digest":hex(&Sha256::digest(intent.value().to_string())),
        "proof":enrollment.map(|plan| {
            let mut proof = plan.proof.clone();
            proof["visible"] = plan.visible.into();
            proof
        }),
        "ceilings":job.ceilings,"entries":entries,
        "frames":job.frames.iter().map(|root| root.to_string()).collect::<Vec<_>>(),
        "child_roots":job.logged.iter().map(|root| root.to_string()).collect::<Vec<_>>(),
    });
    (value, warnings)
}

fn release_hint(release: &Release) -> Value {
    json!([
        release.id().to_string(),
        release.version().to_string(),
        hex(&release.root().0),
        release.index().to_string(),
    ])
}

fn members(jobs: &[plan::Job]) -> Vec<String> {
    jobs.iter().map(|job| job.id.to_string()).collect()
}
