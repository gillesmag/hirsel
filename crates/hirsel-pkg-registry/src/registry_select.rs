//! Named commands share one accepted pair of checkpoints per trust domain.
use crate::origin::Origin;
use crate::package_content::{Binding, Id, Library, Root};
use crate::package_manifest::{SourceLocation, name::Version};
use crate::package_resolve::Resolution;
use crate::package_sources::Libraries;
use crate::package_sources::{Entry, PackageSources};
use crate::package_workspace::{Edge, Workspace};
use crate::registry_verify::Release;
use crate::registry_verify::notes::Checkpoint;
use crate::registry_verify::status::{Disposition, Status, StatusReplay};
use serde::Serialize;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

type Failure = Box<dyn std::error::Error>;

#[derive(Debug)]
pub struct NoEligible(String);

impl std::fmt::Display for NoEligible {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "{}: no eligible registry release", self.0)
    }
}
impl std::error::Error for NoEligible {}

#[derive(Debug)]
pub struct RegistryCooldown {
    pub origin: Origin,
    pub package: String,
    pub wait_seconds: u64,
    /// The newest release every other check accepts, and its verified age.
    pub youngest: (Version, u64),
}
impl std::fmt::Display for RegistryCooldown {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "no eligible registry release for {} is outside the {} wait",
            self.package,
            wait_text(self.wait_seconds)
        )
    }
}
impl std::error::Error for RegistryCooldown {}

/// A verified publication age, in whole hours from one hour up.
pub fn age_text(seconds: u64) -> String {
    if seconds >= 3600 {
        format!("{} h", seconds / 3600)
    } else {
        format!("{seconds} s")
    }
}

pub fn wait_text(seconds: u64) -> String {
    if seconds.is_multiple_of(3600) {
        format!("{} h", seconds / 3600)
    } else {
        format!("{seconds} s")
    }
}

pub struct Query {
    pub name: String,
    pub major: Option<u32>,
    pub exact: Option<Version>,
}

impl Query {
    pub fn parse(text: &str) -> Result<Option<Self>, Failure> {
        let (name, suffix) = text
            .split_once('@')
            .map_or((text, None), |(n, v)| (n, Some(v)));
        if !crate::package_manifest::name::scoped(name) {
            return Ok(None);
        }
        let (major, exact) = match suffix {
            None => (None, None),
            Some(v) if !v.contains('.') => {
                let major = v.parse::<u32>()?;
                if major.to_string() != v {
                    return Err("invalid registry major".into());
                }
                (Some(major), None)
            }
            Some(v) => {
                let version = Version::parse(v).ok_or("expected an exact registry version")?;
                (Some(version.major), Some(version))
            }
        };
        Ok(Some(Self {
            name: name.to_owned(),
            major,
            exact,
        }))
    }
}

type Pins = BTreeMap<(Origin, String), BTreeSet<(Version, Root)>>;

struct LogState {
    release: Checkpoint,
    statuses: std::sync::Arc<StatusReplay>,
}
struct Candidate {
    leaf: Release,
    covering: u64,
}

/// Incoming edges in the proposed graph, excluding manifest rows the command may rebind.
#[derive(Default)]
pub struct Constraints(BTreeMap<Id, Vec<(Id, Binding)>>);

impl Constraints {
    pub fn from_graph(
        workspace: &Workspace,
        libs: &Libraries,
        mutable: impl Fn(&Id, &str) -> bool,
    ) -> Self {
        let mut edges = BTreeMap::<Id, Vec<(Id, Binding)>>::new();
        for (member_id, member) in &workspace.members {
            for (alias, id) in &member.aliases {
                if !mutable(member_id, alias)
                    && let Edge::Published(root, _) = &member.edges[id]
                {
                    edges
                        .entry(id.clone())
                        .or_default()
                        .push((member_id.clone(), Binding::Exact(*root)));
                }
            }
        }
        for lib in libs.values() {
            for (id, binding) in lib.content.bindings.values() {
                if binding.root().is_some() {
                    edges
                        .entry(id.clone())
                        .or_default()
                        .push((lib.content.id.clone(), *binding));
                }
            }
        }
        Self(edges)
    }

    pub fn accepts(&self, id: &Id, root: Root, version: &Version) -> bool {
        self.0.get(id).is_none_or(|edges| {
            edges
                .iter()
                .all(|(_, binding)| binding.accepts(root, version))
        })
    }

    /// The first exact pin that displaces the candidate, ordered by binder identity.
    pub fn blocking_exact(&self, id: &Id, root: Root) -> Option<String> {
        let (binder, pin) = self
            .0
            .get(id)?
            .iter()
            .filter_map(|(binder, binding)| match binding {
                Binding::Exact(pin) if *pin != root => Some((binder, *pin)),
                _ => None,
            })
            .min()?;
        Some(crate::package_resolve::exact_pin(
            &[binder.clone(), id.clone()],
            pin,
        ))
    }
}

pub struct Registry {
    store: PackageSources,
    now: u64,
    logs: BTreeMap<Origin, LogState>,
    names: BTreeMap<String, BTreeMap<Version, Candidate>>,
    denied: BTreeSet<Root>,
    proved: Pins,
}

/// Young replacements participate in graph and authority checks in memory.
#[derive(Default, Clone)]
pub struct YoungTrials(BTreeMap<Root, YoungRelease>);

#[derive(Clone)]
pub struct RetiredRelease {
    pub alias: String,
    pub previous: Version,
    pub reason: String,
    pub message: String,
    pub wait_seconds: u64,
    pub only_replacement: Option<(Version, u64)>,
}

#[derive(Clone)]
struct YoungRelease {
    reason: RetiredRelease,
    encoded: bytes::Bytes,
}

impl YoungRelease {
    fn library(&self) -> Result<Library, Failure> {
        Ok(Library {
            content: crate::package_content::Content::decode_as(&self.encoded, false)?,
            encoded: self.encoded.clone(),
        })
    }
}

impl YoungTrials {
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn reason(self) -> Option<RetiredRelease> {
        self.0.into_values().next().map(|release| release.reason)
    }

    pub fn library(&self, root: Root) -> Result<Option<Library>, Failure> {
        self.0.get(&root).map(YoungRelease::library).transpose()
    }

    pub fn inputs(&self) -> Result<Libraries, Failure> {
        self.0
            .iter()
            .map(|(root, release)| Ok((*root, release.library()?)))
            .collect()
    }
}

pub enum Selection {
    Eligible(Selected),
    YoungOnly {
        trial: Selected,
        reason: RetiredRelease,
    },
}

impl Selection {
    pub fn for_trial(
        self,
        store: &PackageSources,
        young: &mut YoungTrials,
    ) -> Result<Selected, Failure> {
        match self {
            Self::Eligible(choice) => {
                store
                    .cache
                    .install_entry(choice.root, &choice.library.encoded)?;
                Ok(choice)
            }
            Self::YoungOnly { trial, reason } => {
                young.0.entry(trial.root).or_insert_with(|| YoungRelease {
                    reason,
                    encoded: trial.library.encoded.clone(),
                });
                Ok(trial)
            }
        }
    }
}

pub struct Selected {
    pub root: Root,
    pub library: Library,
    pub origin: Origin,
}

impl Registry {
    pub fn store(&self) -> &PackageSources {
        &self.store
    }

    pub fn new(store: &PackageSources) -> Result<Self, Failure> {
        let now = crate::registry_fetch::now().map_err(boxed)?;
        Ok(Self {
            store: store.clone(),
            now,
            logs: BTreeMap::new(),
            names: BTreeMap::new(),
            denied: BTreeSet::new(),
            proved: Pins::new(),
        })
    }

    pub fn heads(&self) -> impl Iterator<Item = (&Origin, &Checkpoint, Option<&Checkpoint>)> {
        self.logs
            .iter()
            .map(|(origin, state)| (origin, &state.release, state.statuses.checkpoint()))
    }

    pub fn open(&mut self, name: &str, pin: Option<&Origin>) -> Result<Origin, Failure> {
        self.open_logs(name, pin, true)
    }

    fn open_logs(
        &mut self,
        name: &str,
        pin: Option<&Origin>,
        selecting: bool,
    ) -> Result<Origin, Failure> {
        let client = self.store.registry().package(name, pin)?;
        let origin = client.route().origin().clone();
        if !self.logs.contains_key(&origin) {
            // Status replay needs this same release head only for advisory evidence.
            // The two independent checkpoint requests can otherwise run together.
            let accepted = std::sync::OnceLock::new();
            let load = || accepted.get_or_init(|| client.release_head(self.now, selecting));
            let checkpoint = || {
                load()
                    .as_ref()
                    .cloned()
                    .map_err(|error| error.to_string().into())
            };
            let cached = self.store.transport.is_offline();
            let hints = || {
                let bytes = client.hint_bytes(name, cached)?;
                client.check_hints(&checkpoint()?, name, cached, bytes)
            };
            let workers = self.store.registry().routes()?.policy.workers;
            let status = || {
                self.store
                    .registry()
                    .status_for(&client, self.now, Some(&checkpoint))
            };
            let (statuses, candidates) = if workers == 1 {
                let _ = load();
                (status(), selecting.then(hints))
            } else {
                std::thread::scope(|scope| {
                    let release = scope.spawn(load);
                    let candidates = (selecting && workers >= 3).then(|| scope.spawn(hints));
                    let statuses = status();
                    let _ = release.join().expect("release checkpoint worker");
                    let candidates = match candidates {
                        Some(job) => Some(job.join().expect("release hint worker")),
                        None => selecting.then(hints),
                    };
                    (statuses, candidates)
                })
            };
            // Return the authoritative read's typed error even if a parallel
            // status or hint read also failed while consulting the checkpoint.
            let release = accepted
                .into_inner()
                .expect("release checkpoint read")
                .map_err(boxed)?;
            if release.is_preview() && self.store.transport.is_offline() {
                return Err(
                    "--offline cannot verify checkpoint freshness for preview (quorum 0)".into(),
                );
            }
            let statuses = statuses.map_err(boxed)?;
            if let Some(rows) = candidates {
                self.names
                    .insert(name.into(), Self::versions(rows.map_err(boxed)?));
            }
            for leaf in client.cached_releases(&release).map_err(boxed)? {
                self.proved
                    .entry((origin.clone(), leaf.id().name.clone()))
                    .or_default()
                    .insert((leaf.version().clone(), leaf.root()));
            }
            self.logs
                .insert(origin.clone(), LogState { release, statuses });
        }
        Ok(origin)
    }

    fn candidates(&mut self, name: &str, origin: &Origin) -> Result<(), Failure> {
        if !self.names.contains_key(name) {
            let client = self.store.registry().package(name, Some(origin))?;
            let rows = client
                .verified_hints(&self.logs[origin].release, name)
                .map_err(boxed)?;
            self.names.insert(name.into(), Self::versions(rows));
        }
        Ok(())
    }

    fn versions(rows: Vec<(crate::registry_fetch::Hint, Release)>) -> BTreeMap<Version, Candidate> {
        rows.into_iter()
            .map(|(hint, leaf)| {
                (
                    hint.version,
                    Candidate {
                        leaf,
                        covering: hint.covering_size,
                    },
                )
            })
            .collect()
    }

    pub fn select(
        &mut self,
        query: &Query,
        pin: Option<(&Origin, Root, &str)>,
        mut accepts: impl FnMut(Root, &Version) -> bool,
    ) -> Result<Selection, Failure> {
        let name = &query.name;
        let origin = self.open(name, pin.map(|p| p.0))?;
        self.candidates(name, &origin)?;
        let versions = &self.names[name];
        let statuses = &self.logs[&origin].statuses;
        let client = self.store.registry().package(name, Some(&origin))?;
        let before = pin
            .map(|(_, root, alias)| {
                versions
                    .iter()
                    .find(|(v, c)| {
                        c.leaf.root() == root && query.major.is_none_or(|major| v.major == major)
                    })
                    .map(|(v, _)| (v, statuses.state(root), alias))
                    .ok_or_else(|| format!("{name} {root} lacks verified release inclusion"))
            })
            .transpose()?;
        let wait = self.store.registry().routes()?.policy.age;
        let mut young = Vec::new();
        let mut selected = None;
        for (v, candidate) in versions.iter().rev() {
            let current = pin.is_some_and(|(_, root, _)| candidate.leaf.root() == root);
            if query.major.is_some_and(|major| major != v.major)
                || query
                    .exact
                    .as_ref()
                    .map_or(!current && !v.pre.is_empty(), |exact| exact != v)
                || before
                    .is_some_and(|(old, _, _)| v < old || (old.major == 0 && old.minor != v.minor))
                || self.denied.contains(&candidate.leaf.root())
                || statuses
                    .state(candidate.leaf.root())
                    .is_some_and(|s| s.disposition != Disposition::Active)
                || !accepts(candidate.leaf.root(), v)
            {
                continue;
            }
            if candidate.leaf.time() > self.now {
                return Err("registry publication is in the future".into());
            }
            if query.exact.is_none() && !current {
                let published = client
                    .publication_time(&candidate.leaf, Some(candidate.covering), self.now)
                    .map_err(boxed)?;
                let age = self
                    .now
                    .checked_sub(published)
                    .ok_or("registry publication is in the future")?;
                if age < wait {
                    young.push((candidate, age));
                    continue;
                }
            }
            selected = Some(candidate);
            break;
        }
        let reason = if selected.is_none()
            && let Some((
                old,
                Some(Status {
                    disposition: Disposition::Retired { reason, message },
                    ..
                }),
                alias,
            )) = before
            && let Some((candidate, age)) = young.first()
        {
            selected = Some(candidate);
            Some(RetiredRelease {
                alias: alias.to_owned(),
                previous: old.clone(),
                reason: reason.clone(),
                message: message.clone(),
                wait_seconds: wait,
                only_replacement: (young.len() == 1)
                    .then(|| (candidate.leaf.version().clone(), *age)),
            })
        } else {
            None
        };
        if selected.is_none()
            && pin.is_none()
            && let Some((candidate, age)) = young.first()
        {
            return Err(RegistryCooldown {
                origin,
                package: name.clone(),
                wait_seconds: wait,
                youngest: (candidate.leaf.version().clone(), *age),
            }
            .into());
        }
        let candidate = selected.ok_or_else(|| NoEligible(name.clone()))?;
        let root = candidate.leaf.root();
        let library = match self.store.cache.read(root)? {
            Entry::Present(lib) => lib,
            _ => client
                .frame(statuses, candidate.leaf.id(), root, |_| Ok(()))
                .map_err(boxed)?,
        };
        if library.content.id != *candidate.leaf.id()
            || library.content.version != *candidate.leaf.version()
        {
            return Err(format!("{name} {root}: registry release differs from its content").into());
        }
        let trial = Selected {
            root,
            library,
            origin,
        };
        Ok(match reason {
            Some(reason) => Selection::YoungOnly { trial, reason },
            None => Selection::Eligible(trial),
        })
    }

    pub fn deny(&mut self, root: Root) -> bool {
        self.denied.insert(root)
    }

    pub fn add_candidate(
        &mut self,
        query: &Query,
        libs: &Libraries,
        options_alias: Option<&str>,
        shared: bool,
        workspace: &Workspace,
    ) -> Result<Selected, Failure> {
        let alias = options_alias.unwrap_or_else(|| hirsel_core_resolve::short_name(&query.name));
        let constraints = Constraints::from_graph(workspace, libs, |id, a| {
            a == alias
                && (workspace.member.as_ref() == Some(id)
                    || (shared
                        && matches!(
                            workspace.members[id].package.dependencies.get(a),
                            Some(crate::package_manifest::Dependency::Inherited)
                        )))
        });
        match self.select(query, None, |r, v| {
            constraints.accepts(
                &Id {
                    name: query.name.clone(),
                    major: v.major,
                },
                r,
                v,
            )
        })? {
            Selection::Eligible(selected) => Ok(selected),
            Selection::YoungOnly { .. } => Err(NoEligible(query.name.clone()).into()),
        }
    }

    /// The logged facts a consumer consents to before binding a release it selected:
    /// its log index, verified age, the route's witness state, the scope's current
    /// subject set and the release's status.
    pub fn release_facts(
        &self,
        name: &str,
        origin: &Origin,
        root: Root,
    ) -> Result<ReleaseFacts, Failure> {
        let candidate = self
            .names
            .get(name)
            .and_then(|versions| versions.values().find(|c| c.leaf.root() == root))
            .ok_or_else(|| format!("{name} {root} lacks verified release inclusion"))?;
        let client = self.store.registry().package(name, Some(origin))?;
        let published = client
            .publication_time(&candidate.leaf, Some(candidate.covering), self.now)
            .map_err(boxed)?;
        let head = &self.logs[origin].release;
        let scope = name.rsplit_once('/').map_or(name, |(scope, _)| scope);
        Ok(ReleaseFacts {
            release: candidate.leaf.index(),
            age: self
                .now
                .checked_sub(published)
                .ok_or("registry publication is in the future")?,
            wait: self.store.registry().routes()?.policy.age,
            witnesses: client.route().witnesses().to_vec(),
            scope: scope.to_owned(),
            binding: client.scope_binding(head, scope).map_err(boxed)?,
            finding: self.finding(origin, root)?,
        })
    }

    pub fn finding(&self, origin: &Origin, root: Root) -> Result<Finding, Failure> {
        let log = &self.logs[origin];
        Finding::new(log.release.is_preview(), log.statuses.state(root))
    }

    fn verify_pins(&self, pins: &Pins, workers: usize) -> Result<(), Failure> {
        let mut checks = Vec::new();
        for (key @ (origin, name), required) in pins {
            if self
                .proved
                .get(key)
                .is_some_and(|known| required.is_subset(known))
            {
                continue;
            }
            if let Some(versions) = self.names.get(name) {
                if required.iter().any(|(version, root)| {
                    versions.get(version).is_none_or(|c| c.leaf.root() != *root)
                }) {
                    return Err(format!(
                        "{name} lacks verified release inclusion for its pinned version and root"
                    )
                    .into());
                }
            } else {
                checks.push((
                    self.store.registry().package(name, Some(origin))?,
                    &self.logs[origin].release,
                    name,
                    required,
                ));
            }
        }
        for batch in checks.chunks(workers) {
            std::thread::scope(|scope| {
                batch
                    .iter()
                    .map(|(client, head, name, required)| {
                        scope.spawn(|| client.verify_pins(head, name, required))
                    })
                    .collect::<Vec<_>>()
                    .into_iter()
                    .try_for_each(|job| {
                        job.join()
                            .expect("registry inclusion worker")
                            .map_err(boxed)
                    })
            })?;
        }
        Ok(())
    }

    pub fn resolve_add(
        &mut self,
        entries: Libraries,
        named_roots: impl IntoIterator<Item = Root>,
        overlay: Workspace,
        fetched: &mut BTreeSet<String>,
    ) -> Result<Resolution, Failure> {
        // A named release must prove its direct floor bindings even when the
        // consumer selects a different effective root. Those claims are known
        // before resolving the rest of the graph.
        let mut pins = Pins::new();
        for lib in named_roots
            .into_iter()
            .filter_map(|root| entries.get(&root))
        {
            for (id, binding) in lib.content.bindings.values() {
                if let Binding::Floor {
                    tested,
                    minor,
                    patch,
                } = binding
                {
                    let client = self.store.registry().package(&id.name, None)?;
                    let origin = client.route().origin();
                    if self.logs.contains_key(origin) {
                        let version = Version {
                            major: id.major,
                            minor: *minor,
                            patch: *patch,
                            pre: String::new(),
                        };
                        pins.entry((origin.clone(), id.name.clone()))
                            .or_default()
                            .insert((version, *tested));
                    }
                }
            }
        }
        pins.retain(|key, required| {
            !self
                .proved
                .get(key)
                .is_some_and(|known| required.is_subset(known))
        });
        let resolve = |store| Resolution::resolve_cached(overlay, store, false, entries, fetched);
        if pins.is_empty() {
            return resolve(self.store.clone());
        }
        let workers = self.store.registry().routes()?.policy.workers;
        if workers == 1 {
            self.verify_pins(&pins, 1)?;
            for (key, checked) in pins {
                self.proved.entry(key).or_default().extend(checked);
            }
            return resolve(self.store.clone());
        }
        let hint_workers = pins.len().min((workers / 3).max(1));
        let store = self.store.with_frame_workers(workers - hint_workers);
        let (trial, proof) = std::thread::scope(|scope| {
            let proof = scope.spawn(|| {
                self.verify_pins(&pins, hint_workers)
                    .map_err(|e| e.to_string())
            });
            let trial = resolve(store);
            (trial, proof.join().expect("registry floor proof worker"))
        });
        let trial = trial?;
        proof?;
        for (key, checked) in pins {
            self.proved.entry(key).or_default().extend(checked);
        }
        Ok(trial)
    }

    /// Follow the effective roots, retaining the carrier of an unlogged exact child.
    pub fn graph(
        &mut self,
        res: &Resolution,
        selected: Option<&Id>,
    ) -> Result<BTreeMap<Id, Finding>, Failure> {
        let work = res
            .workspace
            .members
            .keys()
            .filter(|id| selected.is_none_or(|member| member == *id))
            .map(|id| (id.clone(), None, false))
            .collect();
        self.walk(res, work)
    }

    /// The closure of one logged registry row: rows outside it are not verified.
    pub fn graph_of(
        &mut self,
        res: &Resolution,
        id: &Id,
        origin: &Origin,
    ) -> Result<BTreeMap<Id, Finding>, Failure> {
        self.walk(res, vec![(id.clone(), Some(origin.clone()), true)])
    }

    fn walk(
        &mut self,
        res: &Resolution,
        mut work: Vec<(Id, Option<Origin>, bool)>,
    ) -> Result<BTreeMap<Id, Finding>, Failure> {
        let source = |id: &Id, declared: Option<&SourceLocation>| {
            let source = res
                .workspace
                .selections
                .get(id)
                .and_then(|(_, s)| s.as_ref())
                .or(declared);
            match source {
                Some(SourceLocation::Registry(origin)) => Some(origin.clone()),
                _ => None,
            }
        };
        let mut pins = Pins::new();
        let mut seen = BTreeSet::new();
        let mut result = BTreeMap::new();
        while let Some((id, carrier, logged)) = work.pop() {
            if !seen.insert((id.clone(), carrier.clone(), logged)) {
                continue;
            }
            if let Some(member) = res.workspace.members.get(&id) {
                for (child, edge) in &member.edges {
                    match edge {
                        Edge::Toolchain => {}
                        Edge::Member => work.push((child.clone(), None, false)),
                        Edge::Published(_, locator) => {
                            work.push((child.clone(), source(child, locator.as_ref()), true))
                        }
                    }
                }
                continue;
            }
            let Some(root) = res.published.get(&id).copied() else {
                continue;
            };
            let lib = &res.libraries[&root];
            if let Some(origin) = &carrier {
                if logged {
                    self.open_logs(&id.name, Some(origin), false)?;
                    pins.entry((origin.clone(), id.name.clone()))
                        .or_default()
                        .insert((lib.content.version.clone(), root));
                }
                let finding = self.finding(origin, root)?;
                result
                    .entry(id.clone())
                    .or_insert_with(Vec::new)
                    .push(finding);
            }
            for (child, binding) in lib.content.bindings.values() {
                if binding.root().is_none() {
                    continue;
                }
                if let Binding::Floor {
                    tested,
                    minor,
                    patch,
                } = binding
                    && carrier.is_some()
                {
                    let origin = self.open_logs(&child.name, None, false)?;
                    let floor = Version {
                        major: child.major,
                        minor: *minor,
                        patch: *patch,
                        pre: String::new(),
                    };
                    pins.entry((origin.clone(), child.name.clone()))
                        .or_default()
                        .insert((floor, *tested));
                    work.push((child.clone(), Some(origin), true));
                } else if let Some(explicit) = source(child, None) {
                    work.push((child.clone(), Some(explicit), true));
                } else {
                    work.push((child.clone(), carrier.clone(), false));
                }
            }
        }
        self.verify_pins(&pins, self.store.registry().routes()?.policy.workers)?;
        Ok(result
            .into_iter()
            .map(|(k, v)| (k, Finding::merge(v)))
            .collect())
    }
}

fn boxed(e: Box<dyn std::error::Error + Send + Sync>) -> Failure {
    e
}

pub struct ReleaseFacts {
    pub release: u64,
    pub age: u64,
    /// The configured minimum age an inexact query waits for.
    pub wait: u64,
    /// The pinned witness operators; none on a preview route.
    pub witnesses: Vec<String>,
    pub scope: String,
    pub binding: Option<crate::registry_verify::ScopeBinding>,
    pub finding: Finding,
}

#[derive(Default, Serialize)]
pub struct Finding {
    pub status: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    pub trust: Option<&'static str>,
    pub advisories: BTreeMap<String, Value>,
}
impl Finding {
    fn new(preview: bool, state: Option<&Status>) -> Result<Self, Failure> {
        let (status, reason, message) = match state.map(|s| &s.disposition) {
            None | Some(Disposition::Active) => ("active", None, None),
            Some(Disposition::Retired { reason, message }) => {
                ("retired", Some(reason.clone()), Some(message.clone()))
            }
            Some(Disposition::TakenDown { reason, message }) => {
                ("taken-down", Some(reason.clone()), Some(message.clone()))
            }
        };
        let mut advisories = BTreeMap::new();
        for (id, bytes) in state.into_iter().flat_map(|s| &s.advisories) {
            advisories.insert(id.clone(), serde_json::from_slice(bytes)?);
        }
        Ok(Self {
            status,
            reason,
            message,
            trust: preview
                .then_some("single-operator signed-log wipeable preview (quorum 0), unwitnessed"),
            advisories,
        })
    }

    fn merge(items: Vec<Self>) -> Self {
        let mut merged = Self {
            status: "active",
            ..Default::default()
        };
        for item in items {
            merged.trust = merged.trust.or(item.trust);
            if item.status != "active" && merged.status != "taken-down" {
                merged.status = item.status;
                merged.reason = item.reason;
                merged.message = item.message;
            }
            merged.advisories.extend(item.advisories);
        }
        merged
    }
}

pub fn require_active(findings: &BTreeMap<Id, Finding>) -> Result<(), Failure> {
    for (id, finding) in findings {
        if finding.status != "active" {
            return Err(format!(
                "{id} is {} ({}: {})",
                finding.status,
                finding.reason.as_deref().unwrap_or_default(),
                finding.message.as_deref().unwrap_or_default()
            )
            .into());
        }
    }
    Ok(())
}
