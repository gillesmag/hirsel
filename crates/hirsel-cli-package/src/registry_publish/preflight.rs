use super::{Failure, now};
use hirsel_pkg::origin::Origin;
use hirsel_pkg::package_content::{Id, Root};
use hirsel_pkg::package_lock::parse_rows;
use hirsel_pkg::package_manifest::name::Version;
use hirsel_pkg::package_store::Entry;
use hirsel_pkg::package_workspace::{Edge, Workspace};
use hirsel_pkg_registry::package_lock::Lock;
use hirsel_pkg_registry::package_sources::PackageSources;
use hirsel_pkg_registry::registry_fetch::Client;
use hirsel_pkg_registry::registry_verify::notes::Checkpoint;
use hirsel_pkg_registry::registry_verify::{Error as TrustError, Hash, Release};
use std::collections::{BTreeMap, btree_map};
use std::sync::Arc;

#[derive(Clone, Eq, Ord, PartialEq, PartialOrd)]
pub(super) struct ReceivingLog(Origin, Hash);

impl ReceivingLog {
    pub(super) fn of(client: &Client<'_>) -> Self {
        let route = client.route();
        Self(route.origin().clone(), route.trust_digest())
    }
}

/// Each receiving log is pinned to one accepted checkpoint during planning. Releases in
/// this cache are valid only at that checkpoint, never under another route or trust policy.
#[derive(Default)]
pub(super) struct History(BTreeMap<ReceivingLog, CheckpointHistory>);

struct CheckpointHistory {
    head: Checkpoint,
    releases: BTreeMap<(Id, Root), BTreeMap<Version, Arc<Release>>>,
}

impl History {
    pub(super) fn prove(
        &mut self,
        target: &Client<'_>,
        id: &Id,
        version: Option<&Version>,
        root: Root,
    ) -> Result<Option<&Arc<Release>>, Failure> {
        let log = match self.0.entry(ReceivingLog::of(target)) {
            btree_map::Entry::Occupied(entry) => entry.into_mut(),
            btree_map::Entry::Vacant(entry) => {
                let head = now()
                    .and_then(|time| target.after_submit().release_checkpoint(time))
                    .map_err(|error| unavailable(target, id, version, root, error))?;
                entry.insert(CheckpointHistory {
                    head,
                    releases: BTreeMap::new(),
                })
            }
        };
        let versions = log.releases.entry((id.clone(), root)).or_default();
        if versions.is_empty() {
            versions.extend(
                lookup(target, &log.head, id, version, root)?
                    .map(|release| (release.version().clone(), Arc::new(release))),
            );
        }
        Ok(match version {
            Some(version) => versions.get(version),
            None => versions.values().next(),
        })
    }
}

/// Check declared release pins before the resolver tries to acquire their frames.
pub(super) fn declared(
    workspace: &Workspace,
    order: &[Id],
    all: bool,
    store: &PackageSources,
) -> Result<History, Failure> {
    let mut history = History::default();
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
            let target = store.registry().package(&publisher.name, None)?;
            let version = || known_version(workspace, store, id, root);
            require_route(store, &target, id).map_err(|error| {
                format!(
                    "dependency {} with expected root {root}: {error}",
                    label(id, version().as_ref())
                )
            })?;
            history
                .prove(&target, id, None, root)?
                .ok_or_else(|| unlogged(&target, id, version().as_ref(), root))?;
        }
    }
    Ok(history)
}

fn known_version(
    workspace: &Workspace,
    store: &PackageSources,
    id: &Id,
    root: Root,
) -> Option<Version> {
    if let Ok(Entry::Present(library)) = store.cache.read(root)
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
    store: &PackageSources,
    target: &Client<'_>,
    id: &Id,
) -> Result<(), Failure> {
    let dependency = store.registry().package(&id.name, None)?;
    let route = dependency.route();
    let receiving = target.route();
    if ReceivingLog::of(&dependency) != ReceivingLog::of(target) {
        return Err(format!(
            "its registry route selects {} with different log trust from {}; route the dependency to the receiving registry and publish it there first",
            route.origin(),
            receiving.origin(),
        )
        .into());
    }
    Ok(())
}

fn unavailable(
    target: &Client<'_>,
    id: &Id,
    version: Option<&Version>,
    root: Root,
    error: Box<dyn std::error::Error + Send + Sync>,
) -> Failure {
    if error.is::<TrustError>() {
        return error;
    }
    format!(
        "{}: could not verify dependency {} with expected root {root}: {error}",
        target.route().origin(),
        label(id, version)
    )
    .into()
}

fn lookup(
    target: &Client<'_>,
    head: &Checkpoint,
    id: &Id,
    version: Option<&Version>,
    root: Root,
) -> Result<Option<Release>, Failure> {
    let origin = target.route().origin();
    let hints = match target.verified_hints(head, &id.name) {
        Ok(hints) => hints,
        // The client uses this diagnostic for a 404 on /versions/<name>.
        Err(error)
            if error.to_string() == format!("no version hints for {} at {origin}", id.name) =>
        {
            return Ok(None);
        }
        Err(error) => return Err(unavailable(target, id, version, root, error)),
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
