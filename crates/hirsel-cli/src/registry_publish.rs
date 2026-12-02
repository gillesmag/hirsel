//! Submit releases to the registry's authenticated release log.

use hirsel_cli_args::{RegistryPublishOption, Request};
use hirsel_pkg::package_content::Id;
use hirsel_pkg::package_manifest::name::scoped;
use hirsel_pkg::package_resolve::Resolution;
use hirsel_pkg::package_store::PackageStore;
use hirsel_pkg::package_workspace::Workspace;
use hirsel_pkg::registry_fetch::now;
use hirsel_pkg::registry_verify::{Action, Release, ScopeBinding, decimal};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub(crate) mod keygen;
mod plan;
mod signer;
mod wire;

#[cfg(test)]
mod laws;

type Failure = Box<dyn std::error::Error>;
const METADATA_LIMIT: usize = 1 << 20;

#[derive(Default)]
struct Options {
    workspace: bool,
    source_commit: Option<String>,
    package_store: Option<PathBuf>,
    libraries: Option<String>,
    key: Option<String>,
    agent_key: Option<String>,
}

impl Options {
    fn read(options: Vec<RegistryPublishOption>) -> Result<Self, Failure> {
        use RegistryPublishOption::*;
        let mut opts = Self::default();
        for option in options {
            match option {
                PublishWorkspace => opts.workspace = true,
                PublishSourceCommit(value) => {
                    if !matches!(value.len(), 40 | 64) || !value.bytes().all(lower_hex) {
                        return Err(
                            "--source-commit requires a lowercase 40- or 64-digit Git object name"
                                .into(),
                        );
                    }
                    opts.source_commit = Some(value);
                }
                PackageStore(value) => opts.package_store = Some(value.into()),
                Libraries(value) => opts.libraries = Some(value),
                SignerKey(value) => opts.key = Some(value),
                SignerAgentKey(value) => opts.agent_key = Some(value),
            }
        }
        Ok(opts)
    }
}

fn lower_hex(b: u8) -> bool {
    b.is_ascii_digit() || (b'a'..=b'f').contains(&b)
}

fn hex(bytes: &[u8]) -> String {
    hirsel_core_ids::hex::encode(bytes)
}

pub(crate) fn run(
    request: Request<RegistryPublishOption>,
    mut check: impl FnMut(&Resolution, &Id, Option<&str>) -> Result<(), Failure>,
) -> Result<(), Failure> {
    let mut options = Options::read(request.options)?;
    let dir = Path::new(request.positional.as_deref().unwrap_or("."));
    let workspace = Workspace::discover_for(dir, !options.workspace)?
        .ok_or_else(|| format!("{} has no workspace manifest", dir.display()))?;
    let order = plan::order(&workspace, options.workspace)?;
    let store = PackageStore::new(options.package_store.take())?;
    let mut descriptions = BTreeMap::new();
    for id in &order {
        let member = &workspace.members[id];
        if !scoped(&id.name) {
            return Err(format!(
                "{}: {id} needs a scoped package name to publish",
                member.manifest_path.display()
            )
            .into());
        }
        member.check_pins()?;
        if options.workspace || workspace.member.as_ref() == Some(id) {
            let description = member.package.description.clone().unwrap_or_default();
            descriptions.insert(id.clone(), description);
            store.registry(&id.name, None)?;
        }
    }
    let mut signers = signer::Signers::discover(options.key.take(), options.agent_key.take())?;
    let (jobs, mut frames, mut history, store) = {
        let mut resolution = Resolution::resolve(workspace, store, false)?;
        for id in &order {
            check(&resolution, id, options.libraries.as_deref())?;
        }
        let (jobs, frames, history) = plan::prepare(&mut resolution, order, options.workspace)?;
        (jobs, frames, history, resolution.store)
    };

    let mut bindings: BTreeMap<(String, String), ScopeBinding> = BTreeMap::new();
    for job in &jobs {
        let client = store.registry(&job.id.name, None)?;
        let origin = client.route().origin().to_string();
        let scope = job.id.name.rsplit_once('/').expect("scoped member").0;
        let key = (origin.clone(), scope.to_owned());
        if bindings.contains_key(&key) {
            continue;
        }
        let head = now()
            .and_then(|time| client.release_checkpoint(time))
            .map_err(|error| -> Failure { error })?;
        let binding = client
            .scope_binding(&head, scope)
            .map_err(|error| -> Failure { error })?
            .ok_or_else(|| -> Failure {
                format!("{origin}: {scope} is not enrolled in the verified release log").into()
            })?;
        bindings.insert(key, binding);
    }

    for (i, job) in jobs.iter().enumerate() {
        let result = (|| {
            let client = store.registry(&job.id.name, None)?;
            let origin = client.route().origin().to_string();
            let (scope, name) = job.id.name.rsplit_once('/').expect("scoped member");
            let binding = &bindings[&(origin.clone(), scope.to_owned())];
            let root = hex(&job.root.0);
            let children = job
                .logged
                .iter()
                .map(|root| {
                    history
                        .get(root)
                        .map(release_hint)
                        .ok_or_else(|| format!("{root}: child release was not confirmed"))
                })
                .collect::<Result<Vec<_>, _>>()?;
            let intent = signer::Intent {
                origin: &origin,
                action: "publish",
                scope,
                generation: binding.generation,
                root: Some(&root),
                body: json!([
                    "publish-v3",
                    job.id.to_string(),
                    job.version.to_string(),
                    job.min_hirsel.to_string(),
                    descriptions[&job.id],
                    options.source_commit,
                    null,
                    job.ceilings
                ]),
            };
            let signed = signers.authorize(
                &intent,
                &binding.grants,
                Action::Publish(name),
                store.transport.agent(),
            )?;
            eprintln!("registry publish: {} signed by {}", job.id, signed.report);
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
            let receipt = wire::submit(
                &store,
                &client,
                job.root,
                &metadata,
                (&job.frames, &mut frames),
            )?;
            let release = receipt.verify(&client, &job.id, &job.version, job.root)?;
            history.insert(job.root, release);
            println!(
                "{} {} {} ({}/log, leaf {}, head {})",
                job.id,
                job.version,
                job.root,
                origin.strip_prefix("https://").expect("HTTPS route"),
                receipt.index,
                receipt.head_size
            );
            Ok::<(), Failure>(())
        })();
        if let Err(error) = result {
            return Err(format!(
                "registry publish: failed {}: {error}\n  committed: {}\n  unattempted: {}",
                job.id,
                members(&jobs[..i]),
                members(&jobs[i + 1..]),
            )
            .into());
        }
    }
    Ok(())
}

fn release_hint(release: &Release) -> Value {
    json!([
        release.id().to_string(),
        release.version().to_string(),
        hex(&release.root().0),
        release.index().to_string(),
    ])
}

fn members(jobs: &[plan::Job]) -> String {
    if jobs.is_empty() {
        return "none".into();
    }
    jobs.iter()
        .map(|job| job.id.to_string())
        .collect::<Vec<_>>()
        .join(", ")
}
