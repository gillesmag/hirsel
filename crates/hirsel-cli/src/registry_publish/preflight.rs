use super::{Failure, now};
use hirsel_pkg::package_content::{Id, Root};
use hirsel_pkg::package_lock::{Lock, parse_rows};
use hirsel_pkg::package_manifest::SourceLocation;
use hirsel_pkg::package_manifest::name::Version;
use hirsel_pkg::package_store::{Entry, PackageStore};
use hirsel_pkg::package_workspace::{Edge, Workspace};
use hirsel_pkg::registry_fetch::Client;
use hirsel_pkg::registry_verify::{Error as TrustError, Release};
use std::collections::{BTreeMap, btree_map};

/// The source a published binding names when it exists only on this machine: the package
/// store, an archive file, or a `file://` repository.
fn local_source(source: Option<&SourceLocation>) -> Option<String> {
    match source {
        None => Some("the package store".into()),
        Some(source @ SourceLocation::Archive(_)) => Some(source.to_string()),
        Some(SourceLocation::Git(git)) if git.local().is_some() => {
            Some(SourceLocation::Git(git.clone()).to_string())
        }
        Some(_) => None,
    }
}

/// Refuses a publication whose closure binds a dependency to a source on this machine. The
/// release is checked against what others can fetch, so its dependencies come from sources
/// that exist off this machine.
pub(super) fn local_sources(workspace: &Workspace, order: &[Id]) -> Result<(), Failure> {
    for member in order {
        let member = &workspace.members[member];
        for (id, edge) in &member.edges {
            if let Edge::Published(root, source) = edge
                && !workspace.members.contains_key(id)
                && let Some(local) = local_source(source.as_ref())
            {
                return Err(local_refusal(&member.manifest_path, id, *root, &local));
            }
        }
    }
    for (id, (root, source)) in &workspace.selections {
        if let Some(local) = local_source(source.as_ref()) {
            let manifest = workspace.directory.join(hirsel_pkg::package_dir::MANIFEST);
            return Err(local_refusal(&manifest, id, *root, &local));
        }
    }
    Ok(())
}

fn local_refusal(manifest: &std::path::Path, id: &Id, root: Root, local: &str) -> Failure {
    format!(
        "{}: dependency {id} {root} is bound to {local}, a source on this machine; bind a registry release before publishing",
        manifest.display()
    )
    .into()
}

/// Check declared release pins before the resolver tries to acquire their frames.
pub(super) fn declared(
    workspace: &Workspace,
    order: &[Id],
    all: bool,
    store: &PackageStore,
) -> Result<BTreeMap<Root, Release>, Failure> {
    let mut history = BTreeMap::new();
    for member in order {
        for (id, edge) in &workspace.members[member].edges {
            let Edge::Published(recorded, _) = edge else {
                continue;
            };
            if workspace.members.contains_key(id) {
                continue;
            }
            let root = workspace
                .selections
                .get(id)
                .map_or(*recorded, |(root, _)| *root);
            let publisher = if all { member } else { workspace.selected()? };
            let target = store.registry(&publisher.name, None)?;
            let version = || known_version(workspace, store, id, root);
            require_route(store, &target, id).map_err(|error| {
                format!(
                    "dependency {} with expected root {root}: {error}",
                    label(id, version().as_ref())
                )
            })?;
            if let btree_map::Entry::Vacant(entry) = history.entry(root) {
                let release = lookup(&target, id, None, root)?
                    .ok_or_else(|| unlogged(&target, id, version().as_ref(), root))?;
                entry.insert(release);
            }
        }
    }
    Ok(history)
}

fn known_version(
    workspace: &Workspace,
    store: &PackageStore,
    id: &Id,
    root: Root,
) -> Option<Version> {
    if let Ok(Entry::Present(library)) = store.read(root)
        && library.content.id == *id
    {
        return Some(library.content.version);
    }
    let lock = Lock::capture(workspace).ok()??;
    let rows = parse_rows(&lock.bytes).ok()?;
    let row = rows.get(id).filter(|row| row.root() == Some(root))?;
    row.version().cloned()
}

/// A locator from another log cannot be used at the receiving registry.
pub(super) fn require_route(
    store: &PackageStore,
    target: &Client<'_>,
    id: &Id,
) -> Result<(), Failure> {
    let dependency = store.registry(&id.name, None)?;
    let route = dependency.route();
    let receiving = target.route();
    if route.origin() != receiving.origin() || route.trust_digest() != receiving.trust_digest() {
        return Err(format!(
            "its registry route selects {} with different log trust from {}; route the dependency to the receiving registry and publish it there first",
            route.origin(),
            receiving.origin(),
        )
        .into());
    }
    Ok(())
}

pub(super) fn lookup(
    target: &Client<'_>,
    id: &Id,
    version: Option<&Version>,
    root: Root,
) -> Result<Option<Release>, Failure> {
    let origin = target.route().origin();
    let unavailable = |error: Box<dyn std::error::Error + Send + Sync>| -> Failure {
        if error.is::<TrustError>() {
            return error;
        }
        format!(
            "{origin}: could not verify dependency {} with expected root {root}: {error}",
            label(id, version)
        )
        .into()
    };
    let head = now()
        .and_then(|time| target.release_checkpoint(time))
        .map_err(unavailable)?;
    let hints = match target.verified_hints(&head, &id.name) {
        Ok(hints) => hints,
        // The client uses this diagnostic for a 404 on /versions/<name>.
        Err(error)
            if error.to_string() == format!("no version hints for {} at {origin}", id.name) =>
        {
            return Ok(None);
        }
        Err(error) => return Err(unavailable(error)),
    };
    Ok(hints
        .into_iter()
        .map(|(_, release)| release)
        .find(|release| {
            release.id() == id
                && release.root() == root
                && version.is_none_or(|version| release.version() == version)
        }))
}

pub(super) fn unlogged(
    target: &Client<'_>,
    id: &Id,
    version: Option<&Version>,
    root: Root,
) -> String {
    let origin = target.route().origin();
    format!(
        "dependency {} has no authenticated release locator at {origin} for expected root {root}. Publish the dependency with this root to {origin} first.",
        label(id, version)
    )
}

pub(super) fn label(id: &Id, version: Option<&Version>) -> String {
    match version {
        Some(version) => format!("{id} {version}"),
        None => id.to_string(),
    }
}
