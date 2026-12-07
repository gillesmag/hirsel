use crate::package_content::{
    ARCHIVE_LIMIT, ArchiveRow, Content, ForeignCode, Id, Root, Source, archive_digest,
};
use crate::package_dir::MANIFEST;
use crate::package_files::{Captured, FileId, WalkError, open_directory, walk};
use crate::package_manifest::{Dependency, Manifest, Package, SourceLocation};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};

#[derive(Clone, PartialEq)]
pub enum Edge {
    Toolchain,
    Member,
    Published(Root, Option<SourceLocation>),
}

mod cache;
mod capture;
mod library;
pub mod supply;
pub use cache::WorkspaceCache;
use cache::{Layout, MemberPlan, Trace};
use capture::{CaptureBudget, capture_member};
pub use capture::{WorkspaceRootRefusal, archive_path, cycles};

pub struct Member {
    pub directory: PathBuf,
    pub(crate) directory_id: Option<FileId>,
    /// Bound where the toolchain would be: the library root supplies this package's source.
    pub(crate) toolchain: bool,
    /// Brought in from the invoker's library root for a toolchain binding; not a workspace
    /// member. Its `directory` is absolute.
    pub(crate) supplied: bool,
    pub manifest_path: PathBuf,
    pub package: Package,
    pub edges: BTreeMap<Id, Edge>,
    /// Per-consumer policy, outside the content graph and its keys.
    pub ceilings: BTreeMap<String, u32>,
    /// Each dependency's alias, after inherited declarations are expanded.
    pub aliases: BTreeMap<String, Id>,
    pub content: Content,
    pub tests: BTreeMap<String, Source>,
    pub refusal_cases: Vec<RefusalCase>,
}

impl Member {
    pub fn is_toolchain(&self) -> bool {
        self.toolchain
    }
}

/// A refusal case file (PROG-4) and its bytes.
#[derive(Clone)]
pub struct RefusalCase {
    pub path: String,
    pub bytes: bytes::Bytes,
}

pub struct Workspace {
    pub root: File,
    pub directory: PathBuf,
    pub member: Option<Id>,
    pub members: BTreeMap<Id, Member>,
    pub selections: crate::package_manifest::Selections,
    pub workspace_dependencies: BTreeMap<String, Dependency>,
    pub incomplete: bool,
    root_refusal: Option<WorkspaceRootRefusal>,
    /// The invoker's library root (`--libraries`): every toolchain package it holds is built
    /// from its source there, never from the installed copy.
    pub(crate) library_root: Option<PathBuf>,
    inputs: BTreeSet<FileId>,
    manifests: Manifests,
}

struct Discovered {
    dir: File,
    path: PathBuf,
    manifest: Result<Manifest, String>,
}

fn parent(directory: &File) -> io::Result<File> {
    // This ascent discovers workspace ownership; it is not a confined walk.
    hirsel_host_tools::open_parent(directory)
}

pub fn identity(directory: &File) -> io::Result<FileId> {
    directory.metadata().map(|metadata| FileId::of(&metadata))
}

type Manifests = BTreeMap<FileId, Option<Captured>>;

fn refuse_local(id: &Id, manifest: &Path) -> Result<(), String> {
    if crate::package_manifest::name::local(&id.name) {
        return Err(format!(
            "{}: {} is a local name. Offline packing requires a scoped name such as example.com/pkg. Registry enrollment is only required to publish.",
            manifest.display(),
            id.name
        ));
    }
    Ok(())
}

fn capture_manifest(
    trace: &mut Trace,
    manifests: &mut Manifests,
    directory: &File,
    path: &Path,
    budget: &mut CaptureBudget,
) -> Result<Option<Captured>, Box<dyn std::error::Error>> {
    let id = identity(directory)?;
    Ok(match manifests.entry(id) {
        std::collections::btree_map::Entry::Occupied(entry) => entry.get().clone(),
        std::collections::btree_map::Entry::Vacant(entry) => {
            let value = read_manifest_bounded(directory, path, budget)?;
            trace.manifest(id, path, value.as_ref());
            entry.insert(value).clone()
        }
    })
}

pub fn read_manifest(dir: &File, path: &Path) -> Result<Option<Captured>, String> {
    read_manifest_bounded(dir, path, &mut CaptureBudget::default())
}

fn read_manifest_bounded(
    dir: &File,
    path: &Path,
    budget: &mut CaptureBudget,
) -> Result<Option<Captured>, String> {
    let manifest = path.join(MANIFEST);
    let file = match walk(dir, Path::new(MANIFEST)) {
        Ok(file) => file,
        Err(WalkError::Missing) => return Ok(None),
        Err(error) => {
            return Err(format!(
                "{}: {}",
                manifest.display(),
                error.explain("package", "a regular file")
            ));
        }
    };
    let captured = file.read(budget.limit()).map_err(|error| {
        format!(
            "{}: {}",
            manifest.display(),
            error.explain("package", "a regular file")
        )
    })?;
    budget.debit(captured.bytes.len())?;
    Ok(Some(captured))
}

fn ancestor_spelling(path: &Path) -> PathBuf {
    if path.ends_with("..") {
        return path.join("..");
    }
    if path == Path::new(".") {
        return PathBuf::from("..");
    }
    match path.parent() {
        Some(parent) if parent.as_os_str().is_empty() => PathBuf::from("."),
        Some(parent) if parent != path => parent.to_path_buf(),
        _ => path.join(".."),
    }
}

fn discover(
    trace: &mut Trace,
    dir: &Path,
    manifests: &mut Manifests,
    boundary: Option<FileId>,
    budget: &mut CaptureBudget,
    tolerant: bool,
) -> Result<Option<(Discovered, Discovered)>, Box<dyn std::error::Error>> {
    // The directory a request named: its failure names it.
    let mut directory = open_directory(dir).map_err(hirsel_core_ids::path_error::at(dir))?;
    trace.start(&directory)?;
    let mut path = dir.to_path_buf();
    let mut member: Option<Discovered> = None;
    let first;
    loop {
        if let Some(captured) = capture_manifest(trace, manifests, &directory, &path, budget)? {
            let at = path.join(MANIFEST);
            let (workspace, manifest) = if tolerant {
                Manifest::classify_tolerant(&captured.bytes, &at)
            } else {
                Manifest::classify(&captured.bytes, &at)
            };
            if !workspace && member.is_some() {
                manifest?;
            } else {
                let discovered = Discovered {
                    dir: directory.try_clone()?,
                    path: path.clone(),
                    manifest,
                };
                if workspace {
                    first = discovered;
                    break;
                }
                member = Some(discovered);
            }
        }
        let above = trace.parent(&directory)?;
        let id = identity(&directory)?;
        if Some(id) == boundary || identity(&above)? == id {
            let Some(member) = member else {
                return Ok(None);
            };
            let same = Discovered {
                dir: member.dir.try_clone()?,
                path: member.path.clone(),
                manifest: Ok(Manifest {
                    toolchain: None,
                    selections: None,
                    package: None,
                    workspace: None,
                }),
            };
            return Ok(Some((same, member)));
        }
        directory = above;
        path = ancestor_spelling(&path);
    }
    let requested = match member {
        Some(member) => member,
        None => Discovered {
            dir: first.dir.try_clone()?,
            path: first.path.clone(),
            manifest: Ok(Manifest {
                toolchain: None,
                selections: None,
                package: None,
                workspace: None,
            }),
        },
    };
    Ok(Some((first, requested)))
}

impl Workspace {
    /// Use the invoker's library root to identify source members supplied by the
    /// toolchain. Match the directory captured during discovery, including when
    /// the selected library root supplies a member through a symlink. Resolution
    /// supplies every other toolchain package the root holds from its source.
    pub fn with_library_root(mut self, root: Option<&Path>) -> Self {
        let held: BTreeSet<_> = root
            .and_then(|root| std::fs::read_dir(root.join("programs")).ok())
            .into_iter()
            .flatten()
            .filter_map(|entry| {
                let directory = open_directory(&entry.ok()?.path()).ok()?;
                identity(&directory).ok()
            })
            .collect();
        for (id, member) in &mut self.members {
            member.toolchain = member.directory_id.is_some_and(|id| held.contains(&id))
                && crate::package_content::toolchain_major(&id.name) == Some(id.major);
        }
        self.library_root = root.map(Path::to_owned);
        self
    }

    /// The invoker's library root, when the request named one.
    pub fn library_root(&self) -> Option<&Path> {
        self.library_root.as_deref()
    }

    pub fn discover(dir: &Path) -> Result<Option<Self>, Box<dyn std::error::Error>> {
        Self::discover_for(dir, true)
    }

    pub fn discover_vector(
        member: &Path,
        vector: &Path,
    ) -> Result<Option<Self>, Box<dyn std::error::Error>> {
        let directory = open_directory(member)?;
        let original =
            read_manifest(&directory, member)?.ok_or("vector parent has no package manifest")?;
        let prefix = vector
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or("invalid vector path")?;
        let fragment = walk(&directory, &Path::new(prefix).join("test.hcfg"))
            .map_err(|error| error.explain("package", "a vector test fragment"))?
            .read(ARCHIVE_LIMIT)
            .map_err(|error| error.explain("package", "a vector test fragment"))?;
        let source_path = |source: &str| {
            let local = format!("{prefix}/{source}");
            if matches!(walk(&directory, Path::new(&local)), Err(WalkError::Missing)) {
                source.to_owned()
            } else {
                local
            }
        };
        let composed = hirsel_config_schema::vector_static_package(
            &original.bytes,
            &fragment.bytes,
            source_path,
        )?;
        let manifests = BTreeMap::from([(
            identity(&directory)?,
            Some(Captured {
                bytes: composed.into_bytes().into(),
                identity: original.identity,
            }),
        )]);
        Self::discover_with(member, true, false, manifests, None)
    }

    pub fn discover_for(
        dir: &Path,
        needs_package: bool,
    ) -> Result<Option<Self>, Box<dyn std::error::Error>> {
        Self::discover_with(dir, needs_package, false, BTreeMap::new(), None)
    }

    pub fn discover_for_workspace_add(
        dir: &Path,
    ) -> Result<Option<Self>, Box<dyn std::error::Error>> {
        Self::discover_with_budget(
            dir,
            false,
            false,
            BTreeMap::new(),
            None,
            None,
            &mut CaptureBudget::default(),
            true,
        )
    }

    pub fn discover_for_editor(
        dir: &Path,
        overlays: &BTreeMap<FileId, Captured>,
    ) -> Result<Option<Self>, Box<dyn std::error::Error>> {
        let manifests = overlays
            .iter()
            .map(|(&id, manifest)| (id, Some(manifest.clone())))
            .collect();
        Self::discover_with(dir, false, false, manifests, None)
    }

    /// The isolated distribution staging directory with its proposed manifest.
    pub fn staged(
        dir: &Path,
        original: &Captured,
        proposed: &str,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        let key = identity(&open_directory(dir)?)?;
        let proposed = Captured {
            bytes: proposed.as_bytes().into(),
            identity: original.identity,
        };
        let inputs = BTreeMap::from([(key, Some(proposed))]);
        let workspace =
            Self::discover_with(dir, true, false, inputs, None)?.ok_or("missing staged package")?;
        if identity(&workspace.root)? != key || workspace.members.len() != 1 {
            return Err("the staged package must be outside a workspace".into());
        }
        Ok(workspace)
    }

    pub fn discover_pack(dir: &Path) -> Result<Option<Self>, Box<dyn std::error::Error>> {
        Self::discover_with(dir, true, true, BTreeMap::new(), None)
    }

    pub fn scope(dir: &Path) -> Result<File, Box<dyn std::error::Error>> {
        Self::scope_with(dir, false)
    }

    pub fn scope_tolerant(dir: &Path) -> Result<File, Box<dyn std::error::Error>> {
        Self::scope_with(dir, true)
    }

    fn scope_with(dir: &Path, tolerant: bool) -> Result<File, Box<dyn std::error::Error>> {
        let (root, _) = discover(
            &mut Trace::default(),
            dir,
            &mut BTreeMap::new(),
            None,
            &mut CaptureBudget::default(),
            tolerant,
        )?
        .ok_or("no package manifest here; pass --workspace to declare it for the workspace")?;
        Ok(root.dir)
    }

    pub fn with_manifests(
        &self,
        dir: &Path,
        edits: &[(&File, &Captured)],
        needs_package: bool,
    ) -> Result<Option<Self>, Box<dyn std::error::Error>> {
        self.with_manifests_for(dir, edits, needs_package, false)
    }

    pub fn with_manifests_for(
        &self,
        dir: &Path,
        edits: &[(&File, &Captured)],
        needs_package: bool,
        tolerant: bool,
    ) -> Result<Option<Self>, Box<dyn std::error::Error>> {
        let mut manifests = self.manifests.clone();
        for (target, manifest) in edits {
            manifests.insert(identity(target)?, Some((*manifest).clone()));
        }
        // The edited workspace keeps the invoker's library root, so a member it supplies still
        // stands in for its toolchain package.
        Ok(Self::discover_with_budget(
            dir,
            needs_package,
            false,
            manifests,
            None,
            None,
            &mut CaptureBudget::default(),
            tolerant,
        )?
        .map(|workspace| workspace.with_library_root(self.library_root.as_deref())))
    }

    fn discover_with(
        dir: &Path,
        needs_package: bool,
        packing: bool,
        manifests: Manifests,
        cache: Option<&mut WorkspaceCache>,
    ) -> Result<Option<Self>, Box<dyn std::error::Error>> {
        Self::discover_with_budget(
            dir,
            needs_package,
            packing,
            manifests,
            cache,
            None,
            &mut CaptureBudget::default(),
            false,
        )
    }

    /// Capture test inputs under a total budget, optionally stopping ancestor discovery
    /// at the private directory that holds a remote workspace.
    pub fn discover_remote_test(
        dir: &Path,
        boundary: Option<&File>,
        max_files: usize,
        max_bytes: usize,
    ) -> Result<Option<Self>, Box<dyn std::error::Error>> {
        Self::discover_with_budget(
            dir,
            true,
            false,
            BTreeMap::new(),
            None,
            boundary.map(identity).transpose()?,
            &mut CaptureBudget::bounded(max_files, max_bytes),
            false,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn discover_with_budget(
        dir: &Path,
        needs_package: bool,
        packing: bool,
        mut manifests: Manifests,
        cache: Option<&mut WorkspaceCache>,
        boundary: Option<FileId>,
        budget: &mut CaptureBudget,
        tolerant: bool,
    ) -> Result<Option<Self>, Box<dyn std::error::Error>> {
        let parse_manifest = |bytes: &[u8], path: &Path| {
            if tolerant {
                Manifest::parse_tolerant(bytes, path)
            } else {
                Manifest::parse(bytes, path)
            }
        };
        let mut trace = Trace::new(cache.is_some());
        let Some((root, selected)) =
            discover(&mut trace, dir, &mut manifests, boundary, budget, tolerant)?
        else {
            return Ok(None);
        };
        let root_id = identity(&root.dir)?;
        let selected_id = identity(&selected.dir)?;
        let root_manifest = root.path.join(MANIFEST);
        let selected_manifest = selected.path.join(MANIFEST);
        let mut root_config = root.manifest?;
        let mut selected_config = Some(selected.manifest);
        if root_id == selected_id {
            let same = selected_config.take().unwrap()?;
            root_config.selections = root_config.selections.or(same.selections);
            root_config.package = root_config.package.or(same.package);
        }
        if packing {
            let package = if root_id == selected_id {
                root_config.package.as_ref()
            } else {
                selected_config
                    .as_ref()
                    .and_then(|manifest| manifest.as_ref().ok())
                    .and_then(|manifest| manifest.package.as_ref())
            };
            if let Some(package) = package {
                refuse_local(&package.id, &selected_manifest)?;
            }
        }
        let root_refusal = root_config
            .workspace
            .as_ref()
            .filter(|_| root_id == selected_id && root_config.package.is_none())
            .map(|config| WorkspaceRootRefusal::new(root_manifest.clone(), &config.members));
        if needs_package && let Some(refusal) = root_refusal {
            return Err(refusal.into());
        }
        let mut inputs = BTreeSet::new();
        let mut opened = BTreeMap::new();
        let mut drafts = BTreeMap::new();

        let workspace = root_config.workspace;
        let package = root_config.package;
        if let Some(package) = package {
            opened.insert(root_id, package.id.clone());
            drafts.insert(
                package.id.clone(),
                (
                    root.dir.try_clone()?,
                    PathBuf::new(),
                    root_manifest.clone(),
                    package,
                ),
            );
        }
        if let Some(config) = &workspace {
            let mut refusals = Vec::new();
            let mut listed_ids = BTreeSet::from([root_id]);
            for listed in &config.members {
                let result = (|| -> Result<_, Box<dyn std::error::Error>> {
                    let opened_member = walk(&root.dir, Path::new(listed)).map_err(|error| {
                        format!(
                            "{}: workspace.members: {listed:?} {}",
                            root_manifest.display(),
                            error.explain("workspace", "a directory")
                        )
                    })?;
                    let relative = opened_member.path.clone();
                    if relative.to_str().is_none() {
                        return Err(format!(
                        "{}: workspace.members: {listed:?} resolves to a non-UTF-8 directory name",
                        root_manifest.display()
                    )
                    .into());
                    }
                    let dir = opened_member.directory().map_err(|error| {
                        format!(
                            "{}: workspace.members: {listed:?} {}",
                            root_manifest.display(),
                            error.explain("workspace", "a directory")
                        )
                    })?;
                    let dir_id = identity(&dir)?;
                    trace.directory(root_id, Path::new(listed), &relative, dir_id);
                    if !listed_ids.insert(dir_id) {
                        return Err(format!(
                            "{}: workspace.members: {listed:?} is listed twice",
                            root_manifest.display()
                        )
                        .into());
                    }
                    let path = root.path.join(listed);
                    let manifest_path = path.join(MANIFEST);
                    let manifest = if dir_id == selected_id
                        && let Some(manifest) = selected_config.take()
                    {
                        manifest?
                    } else {
                        let captured =
                            capture_manifest(&mut trace, &mut manifests, &dir, &path, budget)?
                                .ok_or_else(|| {
                                    format!("{}: does not exist", manifest_path.display())
                                })?;
                        parse_manifest(&captured.bytes, &manifest_path)?
                    };
                    if manifest.toolchain.is_some() {
                        return Err(format!(
                            "{}: toolchain belongs on the workspace manifest",
                            manifest_path.display()
                        )
                        .into());
                    }
                    if manifest.selections.is_some() {
                        return Err(format!(
                            "{}: selections: only the workspace root's manifest selects",
                            manifest_path.display()
                        )
                        .into());
                    }
                    if manifest.workspace.is_some() {
                        return Err(format!(
                            "{}: workspace.members: {listed:?} belongs to the workspace at {}",
                            root_manifest.display(),
                            manifest_path.display()
                        )
                        .into());
                    }
                    let mut ancestor_path = relative.parent();
                    let mut ancestor = trace.parent(&dir)?;
                    loop {
                        if identity(&ancestor)? == root_id {
                            break;
                        }
                        let Some(relative) = ancestor_path else {
                            return Err(format!(
                                "{}: workspace.members: {listed:?} resolves outside the workspace",
                                root_manifest.display()
                            )
                            .into());
                        };
                        let at = root.path.join(relative);
                        if let Some(captured) =
                            capture_manifest(&mut trace, &mut manifests, &ancestor, &at, budget)?
                        {
                            if parse_manifest(&captured.bytes, &at.join(MANIFEST))?
                                .workspace
                                .is_some()
                            {
                                return Err(format!(
                                "{}: workspace.members: {listed:?} belongs to the workspace at {}",
                                root_manifest.display(),
                                at.join(MANIFEST).display()
                            )
                            .into());
                            }
                        }
                        let above = trace.parent(&ancestor)?;
                        if identity(&above)? == identity(&ancestor)? {
                            return Err(format!(
                                "{}: workspace.members: {listed:?} resolves outside the workspace",
                                root_manifest.display()
                            )
                            .into());
                        }
                        ancestor_path = relative.parent();
                        ancestor = above;
                    }
                    let package = manifest.package.ok_or_else(|| {
                        format!("{}: expected a package record", manifest_path.display())
                    })?;
                    if drafts.contains_key(&package.id) {
                        return Err(format!(
                            "{}: workspace.members: {listed:?} repeats {}",
                            root_manifest.display(),
                            package.id
                        )
                        .into());
                    }
                    Ok((dir_id, dir, relative, manifest_path, package))
                })();
                match result {
                    Ok((dir_id, dir, relative, manifest_path, package)) => {
                        opened.insert(dir_id, package.id.clone());
                        drafts.insert(package.id.clone(), (dir, relative, manifest_path, package));
                    }
                    Err(error) => refusals.push(error.to_string()),
                }
            }
            if let Some(Err(error)) = selected_config {
                refusals.push(error);
            }
            if !refusals.is_empty() {
                return Err(refusals.join("\nhirsel: ").into());
            }
        }
        let member = opened.get(&selected_id).cloned();
        if member.is_none() && root_id != selected_id {
            return Err(format!(
                "{} is inside the workspace at {} but is not one of its members",
                selected_manifest.display(),
                root_manifest.display()
            )
            .into());
        }
        let selections = root_config.selections.unwrap_or_default();
        if let Some(id) = selections.keys().find(|id| drafts.contains_key(*id)) {
            return Err(format!(
                "{}: selections: {id} is a member of this workspace",
                root_manifest.display()
            )
            .into());
        }
        let mut edges_by_member = BTreeMap::new();
        let mut policies = BTreeMap::new();
        let mut incomplete = false;
        let is_removed_toolchain =
            |id: &Id| crate::package_content::toolchain_major(&id.name) != Some(id.major);
        for (id, (_, relative, manifest, package)) in &drafts {
            if package.inherit_charge
                && workspace
                    .as_ref()
                    .and_then(|config| config.charge.as_ref())
                    .is_none()
            {
                return Err(format!(
                    "{}: package.charge: the workspace declares no charge",
                    manifest.display()
                )
                .into());
            }
            let mut edges = BTreeMap::new();
            let mut aliases = BTreeMap::new();
            let mut ceilings = BTreeMap::new();
            for (name, dependency) in &package.dependencies {
                let (dependency, from) = match dependency {
                    Dependency::Inherited => match workspace
                        .as_ref()
                        .and_then(|config| config.dependencies.get(name))
                    {
                        Some(dep) => (dep, Path::new("")),
                        None if tolerant => {
                            incomplete = true;
                            continue;
                        }
                        None => {
                            return Err(format!(
                                "{}: dependencies.{name}: the workspace declares no {name}",
                                manifest.display()
                            )
                            .into());
                        }
                    },
                    other => (other, relative.as_path()),
                };
                let (expected, edge) = match dependency {
                    Dependency::Inherited => unreachable!(),
                    Dependency::Toolchain(id) if tolerant && is_removed_toolchain(id) => {
                        incomplete = true;
                        continue;
                    }
                    Dependency::Toolchain(id) => (id, Edge::Toolchain),
                    Dependency::Member(id, path, ceiling) => {
                        ceilings.insert(name.clone(), *ceiling);
                        let found = if Path::new(path).is_absolute() {
                            None
                        } else {
                            let path = from.join(path);
                            walk(&root.dir, &path).ok().and_then(|entry| {
                                let relative = entry.path.clone();
                                let id = identity(&entry.directory().ok()?).ok()?;
                                trace.directory(root_id, &path, &relative, id);
                                opened.get(&id)
                            })
                        };
                        let found = found.ok_or_else(|| format!("{}: dependencies.{name}: {path} is not a member of the workspace at {}", manifest.display(), root_manifest.display()))?;
                        if id != found {
                            return Err(format!(
                                "{}: dependencies.{name}: {path} is {found}, not {id}",
                                manifest.display()
                            )
                            .into());
                        }
                        (id, Edge::Member)
                    }
                    Dependency::Published(id, root, source, ceiling) => {
                        ceilings.insert(name.clone(), *ceiling);
                        let source = match source {
                            Some(SourceLocation::Archive(path)) => {
                                let path = archive_path(from, path).ok_or_else(|| format!(
                                    "{}: dependencies.{name}: archive {path:?} is not inside the workspace root. To share an archive across packages, add a parent hirsel.hcfg with a pkg_v1.Workspace and members listing the package directories, then use a relative path within that workspace",
                                    manifest.display()
                                ))?;
                                Some(SourceLocation::Archive(path))
                            }
                            other => other.clone(),
                        };
                        (id, Edge::Published(*root, source))
                    }
                };
                if edges
                    .insert(expected.clone(), edge.clone())
                    .is_some_and(|earlier| earlier != edge)
                {
                    return Err(format!(
                        "{}: dependencies.{name}: bindings of {expected} differ",
                        manifest.display()
                    )
                    .into());
                }
                aliases.insert(name.clone(), expected.clone());
            }
            edges_by_member.insert(id.clone(), edges);
            policies.insert(id.clone(), (aliases, ceilings));
        }
        cycles(&edges_by_member)?;
        let mut packed_members = BTreeSet::new();
        if packing && let Some(selected) = &member {
            let mut pending = vec![selected];
            while let Some(id) = pending.pop() {
                if !packed_members.insert(id.clone()) {
                    continue;
                }
                refuse_local(id, &drafts[id].2)?;
                pending.extend(
                    edges_by_member[id]
                        .iter()
                        .filter_map(|(id, edge)| (*edge == Edge::Member).then_some(id)),
                );
            }
        }
        let mut members = BTreeMap::new();
        let mut plans = BTreeMap::new();
        for (id, (dir, directory, manifest_path, package)) in drafts {
            let directory_id = identity(&dir)?;
            let (content, tests, refusal_cases) =
                capture_member(&dir, &manifest_path, &package, &mut inputs, budget)?;
            if packed_members.contains(&id) {
                content.inventory()?;
            }
            let edges = edges_by_member.remove(&id).unwrap();
            let (aliases, ceilings) = policies.remove(&id).unwrap();
            let member = Member {
                directory,
                directory_id: Some(directory_id),
                toolchain: false,
                supplied: false,
                manifest_path,
                package,
                edges,
                aliases,
                ceilings,
                content,
                tests,
                refusal_cases,
            };
            if cache.is_some() {
                plans.insert(id.clone(), MemberPlan::new(directory_id, &member));
            }
            members.insert(id, member);
        }
        let workspace_dependencies: BTreeMap<String, Dependency> = workspace
            .map(|config| {
                config
                    .dependencies
                    .into_iter()
                    .map(|(name, mut dep)| {
                        if let Dependency::Toolchain(id) = &dep
                            && is_removed_toolchain(id)
                        {
                            incomplete = true;
                        }
                        if let Dependency::Published(_, _, Some(SourceLocation::Archive(path)), _) =
                            &mut dep
                            && let Some(normalized) = archive_path(Path::new(""), path)
                        {
                            *path = normalized;
                        }
                        (name, dep)
                    })
                    .collect()
            })
            .unwrap_or_default();
        if let Some(cache) = cache {
            cache.layout = Some(Layout::new(
                dir,
                trace,
                root_id,
                &root.path,
                &member,
                plans,
                &selections,
                &workspace_dependencies,
            ));
        }
        Ok(Some(Self {
            root: root.dir,
            directory: root.path,
            member,
            members,
            selections,
            workspace_dependencies,
            incomplete,
            root_refusal,
            library_root: None,
            inputs,
            manifests,
        }))
    }

    pub fn input_alias(&self, identity: FileId) -> bool {
        self.inputs.contains(&identity)
            || self
                .manifests
                .values()
                .flatten()
                .any(|manifest| manifest.identity == identity)
    }

    pub fn same_manifests(&self, other: &Self) -> bool {
        self.manifests == other.manifests
    }

    pub fn captured_manifest(&self, directory: &File) -> io::Result<Option<&Captured>> {
        Ok(self
            .manifests
            .get(&identity(directory)?)
            .and_then(Option::as_ref))
    }

    pub fn record_input(&mut self, identity: FileId) {
        self.inputs.insert(identity);
    }

    pub fn selected(&self) -> Result<&Id, WorkspaceRootRefusal> {
        self.member.as_ref().ok_or_else(|| {
            self.root_refusal
                .as_ref()
                .expect("discovery requires a package or a workspace root")
                .clone()
        })
    }
}

impl Member {
    /// Whether the library root supplied this toolchain package to resolution; it is not a
    /// member of the workspace.
    pub fn supplied(&self) -> bool {
        self.supplied
    }

    pub fn check_pins(&self) -> Result<(), String> {
        for (module, foreign) in &self.content.foreign {
            let rows: Vec<(String, &ArchiveRow)> = match &foreign.code {
                ForeignCode::Native { archives, .. } => archives
                    .iter()
                    .map(|(target, row)| (format!("archive {:?} for {target}", row.path), row))
                    .collect(),
                ForeignCode::Wasm(row) => vec![(format!("module {:?}", row.path), row)],
            };
            for (what, row) in rows {
                let digest = archive_digest(&row.bytes);
                if digest != row.pin {
                    // GIT-5: the cause is plain when the bytes are a Git LFS pointer.
                    let pointer = row
                        .bytes
                        .starts_with(b"version https://git-lfs.github.com/spec/v1\n");
                    return Err(format!(
                        "{}: foreign.{}: {what} does not match its pin: expected sha256 {}, found sha256 {}{}",
                        self.manifest_path.display(),
                        module.join("."),
                        hirsel_core_ids::hex::encode(&row.pin),
                        hirsel_core_ids::hex::encode(&digest),
                        if pointer {
                            "; it is a Git LFS pointer, and hirsel does not fetch LFS content"
                        } else {
                            ""
                        }
                    ));
                }
            }
        }
        Ok(())
    }
}

/// Read the launch choices of the selected package without building it.
pub fn launch_settings(
    directory: &Path,
) -> Result<crate::package_manifest::ManifestLaunch, Box<dyn std::error::Error>> {
    let Some(workspace) = Workspace::discover(directory)? else {
        return Ok(Default::default());
    };
    let selected = workspace.selected()?;
    Ok(workspace.members[selected].package.launch.clone())
}
