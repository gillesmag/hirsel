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
                // Accepted for existing scripts; confirmation never authorizes enrollment here.
                RegistryYes => (),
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
        if opts.key.is_some() && opts.agent_key.is_some() {
            return Err(Refusal::usage("choose one of --key and --agent-key"));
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
    let scratch = options
        .dry_run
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
    let bindings = enrolled_scopes(&store, jobs.iter().map(|job| &job.id))?;
    let mut signers = (!options.dry_run)
        .then(|| signer::Signers::discover(options.key.take(), options.agent_key.take()))
        .transpose()
        .map_err(Refusal::usage)?;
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
        let key = (origin.clone(), route.trust_digest(), scope.to_owned());
        let binding = &bindings[&key];
        let generation = binding.generation;
        let result = publish_member(
            &mut Publication {
                client: &client,
                store: &store,
                signers: signers.as_mut(),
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

type BindingKey = (String, hirsel_pkg_registry::registry_verify::Hash, String);

fn enrolled_scopes<'a>(
    store: &PackageSources,
    jobs: impl Iterator<Item = &'a Id>,
) -> Result<BTreeMap<BindingKey, ScopeBinding>> {
    let mut targets = BTreeMap::new();
    for id in jobs {
        let client = store
            .registry()
            .package(&id.name, None)
            .map_err(Refusal::usage)?;
        let route = client.route();
        let scope = scope_name(id);
        targets
            .entry((
                route.origin().to_string(),
                route.trust_digest(),
                scope.to_owned(),
            ))
            .or_insert(client);
    }
    let mut bindings = BTreeMap::new();
    let mut missing = Vec::new();
    let time = now().map_err(Refusal::internal)?;
    for (key, client) in targets {
        let (origin, _, scope) = &key;
        let head = client
            .after_submit()
            .release_checkpoint(time)
            .map_err(trust)?;
        if let Some(binding) = client.scope_binding(&head, scope).map_err(trust)? {
            bindings.insert(key, binding);
        } else {
            missing
                .push(json!({"origin": origin, "scope": scope, "next": enrollment::next(scope)}));
        }
    }
    if !missing.is_empty() {
        return Err(Refusal::refused(
            RefusalCode::RegistryEnrollmentRefused,
            "Enroll the missing scopes before publishing. Choose existing public owner keys (`--owner KEY`) or generate a local owner (`--generate-owner`). For a self-certified scope, resume its original plan or use the scope returned by `registry enroll --self-certified`.",
        ).field("missing_scopes", json!(missing)));
    }
    Ok(bindings)
}

struct Publication<'a, 'route> {
    client: &'a hirsel_pkg_registry::registry_fetch::Client<'route>,
    store: &'a PackageSources,
    signers: Option<&'a mut signer::Signers>,
    options: &'a Options,
    history: &'a mut BTreeMap<hirsel_pkg::package_content::Root, Release>,
    frames: &'a mut wire::Frames,
    binding: &'a ScopeBinding,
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
    let root = hex(&job.root.0);
    let intent = signer::Intent {
        origin,
        action: "publish",
        scope,
        generation: publication.binding.generation,
        root: Some(&root),
        body: json!([
            "publish-v4",
            job.id.to_string(),
            job.version.to_string(),
            job.min_hirsel.to_string(),
            description,
            options.source_commit,
            null,
            job.ceilings,
            job.docs.as_ref().map(|docs| docs.digest().to_string()),
        ]),
    };
    let grants = &publication.binding.grants;
    if options.dry_run {
        let (receipt, warnings) = dry_plan(&intent, job, grants);
        let human = vec![format!("plan {receipt}")];
        return Ok(Outcome::new(receipt, warnings, human).dry_run(true));
    }
    let signed = publication
        .signers
        .as_deref_mut()
        .expect("live publication has signers")
        .authorize(&intent, grants, Action::Publish(name), Some(http))
        .map_err(signer_refusal)?;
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
        Ok(locator) => receipt::confirm(publication.client, &locator, job, &intent, grants)?,
        Err(error) if error.code() == RefusalCode::RegistryLabelConflict => {
            receipt::resume_genesis(publication.client, job, &intent, grants)?.ok_or(error)?
        }
        Err(error) => return Err(error),
    };
    publication.history.insert(job.root, confirmed.release);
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
    for warning in &confirmed.warnings {
        lines.push(format!("warning: {}", warning.code.as_str()));
    }
    Ok(Outcome::new(confirmed.receipt, confirmed.warnings, lines))
}

fn dry_plan(
    intent: &signer::Intent<'_>,
    job: &plan::Job,
    grants: &[Grant],
) -> (Value, Vec<hirsel_envelope::Diagnostic>) {
    let entries = json!([{"entry":"release","identity":job.id.to_string(),
        "version":job.version.to_string(),"root":job.root.to_string()}]);
    let mut warnings = Vec::new();
    if enrollment::Paths::for_scope(intent.scope).is_some_and(|paths| paths.recovery.is_file()) {
        warnings.push(contract::warning_recovery_on_disk());
    }
    let value = json!({
        "verb":"publish","dry_run":true,"origin":intent.origin,
        "name":job.id.name,"version":job.version.to_string(),"root":job.root.to_string(),
        "scope":{"name":intent.scope,"generation":intent.generation.to_string(),
            "grants":receipt::grants(grants)},
        "intent_digest":hex(&Sha256::digest(intent.value().to_string())),
        "proof":null,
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
