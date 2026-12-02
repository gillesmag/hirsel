use crate::package_content::{
    ARCHIVE_LIMIT, ArchiveRow, Content, ForeignCode, ForeignModule, Id, Root, Source,
    archive_digest,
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
pub use cache::WorkspaceCache;
use cache::{Layout, MemberPlan, Trace};

pub struct Member {
    pub directory: PathBuf,
    pub(crate) directory_id: Option<FileId>,
    pub(crate) toolchain: bool,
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
    root_refusal: Option<WorkspaceRootRefusal>,
    inputs: BTreeSet<FileId>,
    manifests: Manifests,
}

#[derive(Clone, Debug, Serialize)]
pub struct WorkspaceRootRefusal {
    manifest: PathBuf,
    members: Vec<String>,
    omitted: usize,
}

impl WorkspaceRootRefusal {
    fn new(manifest: PathBuf, members: &[String]) -> Self {
        const SHOWN: usize = 12;
        let mut ordered: Vec<_> = members.iter().collect();
        ordered.sort_unstable();
        Self {
            manifest,
            members: ordered.into_iter().take(SHOWN).cloned().collect(),
            omitted: members.len().saturating_sub(SHOWN),
        }
    }
}

impl std::fmt::Display for WorkspaceRootRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{} is a workspace root, not a package; name a member directory",
            self.manifest.display()
        )?;
        if self.members.is_empty() {
            return write!(f, ". The manifest declares no members");
        }
        write!(f, ". Declared members: ")?;
        for (i, member) in self.members.iter().enumerate() {
            if i != 0 {
                write!(f, ", ")?;
            }
            write!(f, "{member:?}")?;
        }
        if self.omitted != 0 {
            write!(f, ", and {} more (see the manifest)", self.omitted)?;
        }
        Ok(())
    }
}

impl std::error::Error for WorkspaceRootRefusal {}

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

fn file_error(path: &Path, field: &str, file: &str, error: &WalkError) -> String {
    format!(
        "{}: {field} {file:?} {}",
        path.display(),
        error.explain("package", "a regular file")
    )
}

type Manifests = BTreeMap<FileId, Option<Captured>>;

fn refuse_local(id: &Id, manifest: &Path) -> Result<(), String> {
    if crate::package_manifest::name::local(&id.name) {
        return Err(format!(
            "{}: {} is a local name and is never packed; give it a scoped name to publish it",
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
) -> Result<Option<Captured>, Box<dyn std::error::Error>> {
    let id = identity(directory)?;
    Ok(match manifests.entry(id) {
        std::collections::btree_map::Entry::Occupied(entry) => entry.get().clone(),
        std::collections::btree_map::Entry::Vacant(entry) => {
            let value = read_manifest(directory, path)?;
            trace.manifest(id, path, value.as_ref());
            entry.insert(value).clone()
        }
    })
}

pub fn read_manifest(dir: &File, path: &Path) -> Result<Option<Captured>, String> {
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
    file.read(ARCHIVE_LIMIT).map(Some).map_err(|error| {
        format!(
            "{}: {}",
            manifest.display(),
            error.explain("package", "a regular file")
        )
    })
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
) -> Result<Option<(Discovered, Discovered)>, Box<dyn std::error::Error>> {
    let mut directory = open_directory(dir)?;
    trace.start(&directory)?;
    let mut path = dir.to_path_buf();
    let mut member: Option<Discovered> = None;
    let first;
    loop {
        if let Some(captured) = capture_manifest(trace, manifests, &directory, &path)? {
            let (workspace, manifest) = Manifest::classify(&captured.bytes, &path.join(MANIFEST));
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
        if identity(&above)? == identity(&directory)? {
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
    /// the selected library root supplies a member through a symlink.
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
        self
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
        let (root, _) = discover(&mut Trace::default(), dir, &mut BTreeMap::new())?
            .ok_or("no package manifest here; pass --workspace to declare it for the workspace")?;
        Ok(root.dir)
    }

    pub fn with_manifests(
        &self,
        dir: &Path,
        edits: &[(&File, &Captured)],
        needs_package: bool,
    ) -> Result<Option<Self>, Box<dyn std::error::Error>> {
        let mut manifests = self.manifests.clone();
        for (target, manifest) in edits {
            manifests.insert(identity(target)?, Some((*manifest).clone()));
        }
        Self::discover_with(dir, needs_package, false, manifests, None)
    }

    fn discover_with(
        dir: &Path,
        needs_package: bool,
        packing: bool,
        mut manifests: Manifests,
        cache: Option<&mut WorkspaceCache>,
    ) -> Result<Option<Self>, Box<dyn std::error::Error>> {
        let mut trace = Trace::new(cache.is_some());
        let Some((root, selected)) = discover(&mut trace, dir, &mut manifests)? else {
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
                        let captured = capture_manifest(&mut trace, &mut manifests, &dir, &path)?
                            .ok_or_else(|| {
                            format!("{}: does not exist", manifest_path.display())
                        })?;
                        Manifest::parse(&captured.bytes, &manifest_path)?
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
                            capture_manifest(&mut trace, &mut manifests, &ancestor, &at)?
                        {
                            if Manifest::parse(&captured.bytes, &at.join(MANIFEST))?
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
                    Dependency::Inherited => (
                        workspace
                            .as_ref()
                            .and_then(|config| config.dependencies.get(name))
                            .ok_or_else(|| {
                                format!(
                                    "{}: dependencies.{name}: the workspace declares no {name}",
                                    manifest.display()
                                )
                            })?,
                        Path::new(""),
                    ),
                    other => (other, relative.as_path()),
                };
                let (expected, edge) = match dependency {
                    Dependency::Inherited => unreachable!(),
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
                capture_member(&dir, &manifest_path, &package, &mut inputs)?;
            if packed_members.contains(&id) {
                content.inventory()?;
            }
            let edges = edges_by_member.remove(&id).unwrap();
            let (aliases, ceilings) = policies.remove(&id).unwrap();
            let member = Member {
                directory,
                directory_id: Some(directory_id),
                toolchain: false,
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
        if let Some(cache) = cache {
            cache.layout = Some(Layout::new(
                dir,
                trace,
                root_id,
                &root.path,
                &member,
                plans,
                &selections,
            ));
        }
        Ok(Some(Self {
            root: root.dir,
            directory: root.path,
            member,
            members,
            selections,
            root_refusal,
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

fn capture_member(
    dir: &File,
    manifest_path: &Path,
    package: &Package,
    inputs: &mut BTreeSet<FileId>,
) -> Result<(Content, BTreeMap<String, Source>, Vec<RefusalCase>), String> {
    let id = &package.id;
    let mut read = |file: &str, field: &str| {
        let result = walk(dir, Path::new(file))
            .and_then(|file| file.read(ARCHIVE_LIMIT))
            .map_err(|error| file_error(manifest_path, field, file, &error))?;
        inputs.insert(result.identity);
        Ok::<_, String>(result.bytes)
    };
    let mut sources = |listed: &BTreeMap<String, Vec<String>>, field| {
        listed
            .iter()
            .map(|(file, module)| {
                Ok((
                    file.clone(),
                    Source {
                        module: module.clone(),
                        bytes: bytes::Bytes::from_owner(read(file, field)?),
                    },
                ))
            })
            .collect::<Result<BTreeMap<_, _>, String>>()
    };
    let files = sources(&package.sources, "sources:")?;
    let tests = sources(&package.test_sources, "tests.sources:")?;
    let refusal_cases = package
        .refusal_cases
        .iter()
        .map(|path| {
            Ok(RefusalCase {
                path: path.clone(),
                bytes: bytes::Bytes::from_owner(read(path, "tests.refusals:")?),
            })
        })
        .collect::<Result<Vec<_>, String>>()?;
    let mut foreign = BTreeMap::new();
    for (module, spec) in &package.foreign {
        let field = format!("foreign.{}", module.join("."));
        let mut row = |row: &crate::package_manifest::Archive, what: &str| {
            Ok::<_, String>(ArchiveRow {
                path: row.file.clone(),
                pin: row.pin,
                system: row.system.clone(),
                bytes: read(&row.file, &format!("{field}: {what}"))?,
            })
        };
        let code = match &spec.code {
            crate::package_manifest::Code::Native { thread, archives } => ForeignCode::Native {
                thread: *thread,
                archives: archives
                    .iter()
                    .map(|(target, archive)| Ok((target.clone(), row(archive, "archive")?)))
                    .collect::<Result<_, String>>()?,
            },
            crate::package_manifest::Code::Wasm(module) => {
                ForeignCode::Wasm(row(module, "module")?)
            }
        };
        foreign.insert(
            module.clone(),
            ForeignModule {
                symbols: spec.symbols.clone(),
                code,
            },
        );
    }
    let content = Content {
        id: id.clone(),
        version: package.version.clone(),
        min_hirsel: package
            .min_hirsel
            .unwrap_or(hirsel_core_ids::hirsel_version::Core::LOCAL),
        bindings: BTreeMap::new(),
        files,
        foreign,
    };
    Ok((content, tests, refusal_cases))
}

impl Member {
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

pub fn archive_path(from: &Path, path: &str) -> Option<String> {
    if path.is_empty() || path.starts_with('/') {
        return None;
    }
    let mut components: Vec<_> = from.iter().map(|c| c.to_str()).collect::<Option<_>>()?;
    for component in path.split('/') {
        match component {
            "" | "." => {}
            ".." => {
                components.pop()?;
            }
            normal => components.push(normal),
        }
    }
    (!components.is_empty()).then(|| components.join("/"))
}

pub fn cycles(edges: &BTreeMap<Id, BTreeMap<Id, Edge>>) -> Result<(), String> {
    let mut finished = BTreeSet::new();
    for start in edges.keys() {
        if finished.contains(start) {
            continue;
        }
        let member_edges = |id: &Id| {
            edges[id]
                .iter()
                .filter_map(|(id, edge)| matches!(edge, Edge::Member).then_some(id))
        };
        let mut stack = vec![(start, member_edges(start))];
        let mut visiting = BTreeMap::from([(start, 0)]);
        while let Some((id, outgoing)) = stack.last_mut() {
            let Some(next) = outgoing.next() else {
                finished.insert(*id);
                visiting.remove(id);
                stack.pop();
                continue;
            };
            if finished.contains(next) {
                continue;
            }
            if let Some(&first) = visiting.get(next) {
                let mut cycle: Vec<_> = stack[first..].iter().map(|(id, _)| *id).collect();
                let smallest = cycle
                    .iter()
                    .enumerate()
                    .min_by_key(|(_, id)| *id)
                    .unwrap()
                    .0;
                cycle.rotate_left(smallest);
                cycle.push(cycle[0]);
                return Err(format!(
                    "the members' path bindings form a cycle: {}",
                    cycle
                        .iter()
                        .map(ToString::to_string)
                        .collect::<Vec<_>>()
                        .join(" -> ")
                ));
            }
            visiting.insert(next, stack.len());
            stack.push((next, member_edges(next)));
        }
    }
    Ok(())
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
