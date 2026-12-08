use super::{Failure, preflight, wire::Frames};
use hirsel_core_ids::hirsel_version::Core;
use hirsel_pkg::package_content::{ARCHIVE_LIMIT, Binding, Id, Library, PACKAGE_LIMIT, Root};
use hirsel_pkg::package_docs::PackageDocs;
use hirsel_pkg::package_manifest::{SourceLocation, name::Version};
use hirsel_pkg::package_store::Libraries;
use hirsel_pkg::package_workspace::{Edge, Workspace};
use hirsel_pkg_registry::package_resolve::Resolution;
use hirsel_pkg_registry::package_sources::PackageSources;
use hirsel_pkg_registry::registry_verify::Release;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

pub(super) struct Job {
    pub(super) id: Id,
    pub(super) version: Version,
    pub(super) min_hirsel: Core,
    pub(super) root: Root,
    pub(super) ceilings: Vec<(String, Vec<&'static str>)>,
    /// The head followed by the supplied exact-pin frames in digest order.
    pub(super) frames: Vec<Root>,
    /// Children delivered by locator rather than frame, in root order.
    pub(super) logged: BTreeMap<Root, ChildRelease>,
    /// The head's publisher documents (G-51); the intent signs their digest.
    pub(super) docs: Option<PackageDocs>,
}

pub(super) enum ChildRelease {
    Verified(Arc<Release>),
    /// A prior job on this receiving log. No locator until verified readback.
    Planned,
}

pub(super) fn order(workspace: &Workspace, all: bool) -> Result<Vec<Id>, Failure> {
    let mut reached = BTreeSet::new();
    let mut pending = if all {
        workspace.members.keys().collect()
    } else {
        vec![workspace.selected()?]
    };
    let mut remaining = BTreeMap::new();
    let mut dependents = BTreeMap::<_, Vec<_>>::new();
    while let Some(id) = pending.pop() {
        if !reached.insert(id) {
            continue;
        }
        let mut count = 0;
        for (dep, edge) in &workspace.members[id].edges {
            if *edge == Edge::Member {
                count += 1;
                dependents.entry(dep).or_default().push(id);
                pending.push(dep);
            }
        }
        remaining.insert(id, count);
    }
    let mut ready: BTreeSet<_> = remaining
        .iter()
        .filter_map(|(&id, &count)| (count == 0).then_some(id))
        .collect();
    let mut order = Vec::with_capacity(remaining.len());
    while let Some(id) = ready.pop_first() {
        order.push(id.clone());
        for next in dependents.remove(id).unwrap_or_default() {
            let count = remaining.get_mut(next).expect("visited dependent");
            *count -= 1;
            if *count == 0 {
                ready.insert(next);
            }
        }
    }
    if order.len() != reached.len() {
        return Err("workspace path bindings form a cycle".into());
    }
    if order.is_empty() {
        return Err("the workspace has no packages to publish".into());
    }
    Ok(order)
}

pub(super) fn prepare(
    resolution: &mut Resolution,
    order: Vec<Id>,
    all: bool,
    mut history: preflight::History,
    prove_minimum: impl Fn(&std::path::Path, &Id, Root, &Libraries) -> Result<(), Failure>,
) -> Result<(Vec<Job>, Frames), Failure> {
    let coalesced: Vec<_> = resolution
        .published
        .keys()
        .filter(|id| resolution.workspace.members.contains_key(*id))
        .cloned()
        .collect();
    for id in coalesced {
        let (_, archive) = resolution.make_archive(&id)?;
        resolution.libraries.extend(archive.entries);
    }
    let registry = registry_roots(resolution);
    let mut members = BTreeMap::<Id, Root>::new();
    let mut planned = Libraries::new();
    let mut jobs = Vec::new();
    let mut frames = Frames::new()?;
    let mut earlier_jobs = BTreeSet::new();
    let selected = resolution.workspace.member.as_ref();
    for id in order {
        let member = &resolution.workspace.members[&id];
        let mut content = member.content.clone();
        for (alias, child) in &member.aliases {
            let binding = match &member.edges[child] {
                Edge::Toolchain => Binding::Toolchain,
                Edge::Member => {
                    let root = members[child];
                    bind(root, &planned[&root].content.version, all)
                }
                Edge::Published(recorded, source) => {
                    let root = resolution
                        .published
                        .get(child)
                        .copied()
                        .unwrap_or(*recorded);
                    let library = resolution.libraries.get(&root).ok_or_else(|| {
                        format!("{id}: published binding to {child} {root} uses a workspace member; use a path binding to publish it with the workspace")
                    })?;
                    let registry = registry_binding(
                        &resolution.workspace,
                        child,
                        *recorded,
                        source.as_ref(),
                        root,
                    );
                    bind(root, &library.content.version, registry)
                }
            };
            content
                .bindings
                .insert(alias.clone(), (child.clone(), binding));
        }
        let ceilings = content
            .bindings
            .iter()
            .filter_map(|(alias, (_, binding))| {
                if matches!(binding, Binding::Toolchain) {
                    return None;
                }
                let mask = member.ceilings.get(alias).copied().unwrap_or_default();
                let mut kinds = hirsel_core_driver::reachability::authority::card::names(mask);
                kinds.sort_unstable();
                Some((alias.clone(), kinds))
            })
            .collect();
        if all || selected == Some(&id) {
            hirsel_pkg::package_content::check_encoding_minimum(
                content.min_hirsel,
                &member.manifest_path,
            )?;
        }
        let (root, bytes) = content.inventory()?.encode()?;
        let version = content.version.clone();
        let min_hirsel = content.min_hirsel;
        members.insert(id.clone(), root);
        planned.insert(
            root,
            Library {
                content,
                encoded: bytes.into(),
            },
        );
        if all || selected == Some(&id) {
            let dir = (member.manifest_path.parent())
                .filter(|dir| !dir.as_os_str().is_empty())
                .unwrap_or(std::path::Path::new("."));
            let docs = PackageDocs::capture(dir, root)
                .map_err(|refusal| format!("publish: {}: {refusal}", dir.display()))?;
            let mut job = Job {
                ceilings,
                id,
                version,
                min_hirsel,
                root,
                frames: vec![root],
                logged: BTreeMap::new(),
                docs,
            };
            let target = resolution.store.registry().package(&job.id.name, None)?;
            let mut graph = PublicationGraph {
                resolution,
                planned: &planned,
                registry: &registry,
                earlier_jobs: &earlier_jobs,
                history: &mut history,
            };
            let closure = graph.stage(&mut job, &mut frames, &target)?;
            prove_minimum(&member.manifest_path, &job.id, job.root, &closure)?;
            jobs.push(job);
            earlier_jobs.insert((preflight::ReceivingLog::of(&target), root));
        }
    }
    // Drop the preflight compression buffer before sending any request.
    frames.finish_staging();
    Ok((jobs, frames))
}

fn bind(root: Root, version: &Version, allow_floor: bool) -> Binding {
    if allow_floor && version.pre.is_empty() {
        Binding::Floor {
            tested: root,
            minor: version.minor,
            patch: version.patch,
        }
    } else {
        Binding::Exact(root)
    }
}

fn registry_binding(
    workspace: &Workspace,
    id: &Id,
    recorded: Root,
    source: Option<&SourceLocation>,
    tested: Root,
) -> bool {
    let selected = workspace
        .selections
        .get(id)
        .filter(|(root, _)| *root == tested)
        .and_then(|(_, source)| source.as_ref());
    matches!(
        selected.or_else(|| (recorded == tested).then_some(source).flatten()),
        Some(SourceLocation::Registry(_))
    )
}

fn registry_roots(resolution: &Resolution) -> BTreeSet<Root> {
    let active = |id, root| resolution.published.get(id) == Some(root);
    let mut roots = BTreeSet::new();
    for member in resolution.workspace.members.values() {
        if member.supplied() {
            continue;
        }
        for (id, edge) in &member.edges {
            if let Edge::Published(recorded, source) = edge
                && let Some(&root) = resolution.published.get(id)
                && registry_binding(&resolution.workspace, id, *recorded, source.as_ref(), root)
            {
                roots.insert(root);
            }
        }
    }
    for (id, (root, source)) in &resolution.workspace.selections {
        if let Some(SourceLocation::Registry(_)) = source
            && active(id, root)
        {
            roots.insert(*root);
        }
    }
    roots
}

struct PublicationGraph<'a> {
    resolution: &'a Resolution,
    planned: &'a Libraries,
    registry: &'a BTreeSet<Root>,
    earlier_jobs: &'a BTreeSet<(preflight::ReceivingLog, Root)>,
    history: &'a mut preflight::History,
}

impl PublicationGraph<'_> {
    fn library(&self, root: Root) -> Option<&Library> {
        self.planned
            .get(&root)
            .or_else(|| self.resolution.libraries.get(&root))
    }

    fn stage(
        &mut self,
        job: &mut Job,
        frames: &mut Frames,
        target: &hirsel_pkg_registry::registry_fetch::Client<'_>,
    ) -> Result<Libraries, Failure> {
        let mut pending = vec![job.root];
        let mut closure = BTreeSet::new();
        let mut history_required = BTreeSet::new();
        let mut identities = BTreeMap::new();
        let mut expanded = 0u64;
        while let Some(root) = pending.pop() {
            if !closure.insert(root) {
                continue;
            }
            let library = self.library(root).expect("known closure entry");
            if Root::of(&library.encoded) != root {
                return Err(
                    format!("{}: content does not match root {root}", library.content.id).into(),
                );
            }
            if identities
                .insert(&library.content.id, root)
                .is_some_and(|prior| prior != root)
            {
                return Err(format!(
                    "{}: {} appears at two roots in the publication closure",
                    job.id, library.content.id
                )
                .into());
            }
            expanded += library.encoded.len() as u64;
            if expanded > ARCHIVE_LIMIT as u64 || closure.len() > PACKAGE_LIMIT {
                return Err(format!("{}: closure exceeds the registry check limit", job.id).into());
            }
            for (id, binding) in library.content.bindings.values() {
                let Some(child) = binding.root() else {
                    continue;
                };
                let dependency = self.library(child).ok_or_else(|| {
                    format!("{} binds {id} {child}, but its tested content is absent from the checked closure", library.content.id)
                })?;
                if !self.planned.contains_key(&child)
                    && self.resolution.published.get(id) != Some(&child)
                {
                    return Err(format!(
                        "{} binds {id} {child}, which differs from the checked workspace selection",
                        library.content.id
                    )
                    .into());
                }
                hirsel_pkg::package_content::check_identity(id, child, &dependency.content.id)?;
                if let Binding::Floor { minor, patch, .. } = binding {
                    let v = &dependency.content.version;
                    if !v.pre.is_empty() || (v.minor, v.patch) != (*minor, *patch) {
                        return Err(format!(
                            "{id} {child}: floor version differs from tested content"
                        )
                        .into());
                    }
                    history_required.insert(child);
                }
                pending.push(child);
            }
        }
        frames.stage(job.root, &self.planned[&job.root].encoded)?;
        let store = &self.resolution.store;
        let receiving = preflight::ReceivingLog::of(target);
        for root in closure.iter().copied().filter(|root| *root != job.root) {
            let content = &self.library(root).expect("known closure entry").content;
            let id = content.id.clone();
            let version = content.version.clone();
            preflight::require_route(store, target, &id).map_err(|error| {
                format!("dependency {id} {version} with expected root {root}: {error}")
            })?;
            if self.earlier_jobs.contains(&(receiving.clone(), root)) {
                job.logged.insert(root, ChildRelease::Planned);
                continue;
            }
            let release = self
                .history
                .prove(target, &id, Some(&version), root)?
                .ok_or_else(|| preflight::unlogged(target, &id, Some(&version), root))?;
            if self.registry.contains(&root) || history_required.contains(&root) {
                job.logged
                    .insert(root, ChildRelease::Verified(Arc::clone(release)));
            } else {
                frames.stage(
                    root,
                    &self.library(root).expect("known closure entry").encoded,
                )?;
                job.frames.push(root);
            }
        }
        frames.check_total(&job.frames)?;
        Ok(closure
            .into_iter()
            .map(|root| {
                let library = self.library(root).expect("known closure entry");
                (
                    root,
                    Library {
                        content: library.content.clone(),
                        encoded: library.encoded.clone(),
                    },
                )
            })
            .collect())
    }
}
