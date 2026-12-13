use super::code_actions::{self, Proposals, Verdicts};
use super::config::{self, ConfigSchema, Schemas};
use super::diagnostics::{self, Diagnostic, InputOrigins, Origin};
use super::documents::{Document, SourceOverlay, Text};
use super::snapshot::{EditorSnapshot, immutable_path};
use crate::data_check::{self, Binding, DocumentRoot, Selection, Sites, Unresolved};
use hirsel_core_driver::editor_cache::{Cache, Check};
use hirsel_core_driver::{CheckProduct, CheckRequest, CoreImage, Driver, Meter, PackageProduct};
use hirsel_core_ids::ContentHash;
use hirsel_core_ids::DefPath;
use hirsel_core_resolve::{CapturedSource, ModuleSource, NameIndex, PackageManifest};
use hirsel_core_syntax::ParseMode;
use hirsel_pkg::package_content::Id;
use hirsel_pkg::package_dir::MANIFEST;
use hirsel_pkg::package_files::{Captured, FileId, open_directory};
use hirsel_pkg::package_lock::{self, Mode};
use hirsel_pkg::package_workspace::{Member, Workspace, identity};
use hirsel_pkg_registry::package_lock::Lock;
use hirsel_pkg_registry::package_resolve::Resolution;
use hirsel_pkg_registry::package_sources::PackageSources;
use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

#[derive(Clone, Default)]
pub(super) struct EditorInputs {
    pub(super) generation: u64,
    pub(super) related_information: bool,
    pub(super) folders: Option<BTreeSet<PathBuf>>,
    pub(super) overlay: SourceOverlay,
    pub(super) detached: BTreeSet<PathBuf>,
}

impl EditorInputs {
    pub(super) fn owns(&self, path: &Path) -> bool {
        self.detached.contains(path)
            || self
                .folders
                .as_ref()
                .is_none_or(|folders| folders.iter().any(|folder| path.starts_with(folder)))
    }

    pub(super) fn open(&mut self, path: PathBuf, document: Document) -> bool {
        if !self.owns(&path)
            && (config::is_config(&path)
                || path.extension().is_some_and(|ext| ext == "hirsel")
                    && self.manifest_directory(&path).is_none())
        {
            self.detached.insert(path.clone());
        }
        if let std::collections::btree_map::Entry::Vacant(entry) = self.overlay.entry(path) {
            entry.insert(document);
            return true;
        }
        false
    }

    pub(super) fn manifest_directory(&self, path: &Path) -> Option<PathBuf> {
        path.ancestors()
            .skip(1)
            .find(|directory| {
                let manifest = directory.join(MANIFEST);
                (self.owns(&manifest) && self.overlay.contains_key(&manifest))
                    || manifest.symlink_metadata().is_ok()
            })
            .map(Path::to_owned)
    }

    pub(super) fn manifest_overlays(&self) -> BTreeMap<FileId, Captured> {
        self.overlay
            .iter()
            .filter(|(path, _)| {
                path.file_name().is_some_and(|name| name == MANIFEST) && self.owns(path)
            })
            .filter_map(|(path, document)| {
                let directory = open_directory(path.parent()?).ok()?;
                let id = identity(&directory).ok()?;
                // Editor checks are read-only. The directory identity keys a
                // hypothetical manifest even when the file does not exist.
                Some((
                    id,
                    Captured {
                        bytes: document.text.bytes.as_ref().into(),
                        identity: id,
                    },
                ))
            })
            .collect()
    }
}

pub(super) enum Project<'a> {
    Workspace(&'a Resolution),
    Detached(&'a Path),
}

impl Project<'_> {
    pub(super) fn identity(&self) -> &Path {
        match self {
            Self::Workspace(resolved) => &resolved.workspace.directory,
            Self::Detached(path) => path,
        }
    }
}

impl EditorSnapshot {
    fn seed_workspaces(&mut self, obsolete: impl Fn() -> bool) -> BTreeMap<PathBuf, Workspace> {
        let (sources, discovered) = workspace_sources(
            &self.inputs,
            &mut self.origins,
            &self.manifest_overlays,
            obsolete,
        );
        self.member_sources = sources;
        discovered
    }

    fn syntax(&mut self, path: &Path) {
        let mode = self.modes.get(path).copied().unwrap_or(ParseMode::Source);
        self.diagnostics
            .extend(diagnostics::syntax(path, &self.origins[path], mode));
    }

    fn project_problem<'a>(
        &mut self,
        configuration: &Path,
        error: impl ToString,
        paths: impl IntoIterator<Item = &'a PathBuf>,
    ) {
        let message = error.to_string();
        self.configuration(configuration, &message);
        for path in paths {
            if self.inputs.overlay.contains_key(path) {
                self.configuration(path, &message);
            }
            self.syntax(path);
        }
    }
}

// Seed one check per workspace member that has no open file. This lets a
// definition query see reverse dependencies whose documents are still closed.
fn workspace_sources(
    inputs: &EditorInputs,
    origins: &mut BTreeMap<PathBuf, Text>,
    manifest_overlays: &BTreeMap<FileId, Captured>,
    obsolete: impl Fn() -> bool,
) -> (
    BTreeMap<PathBuf, BTreeSet<PathBuf>>,
    BTreeMap<PathBuf, Workspace>,
) {
    let directories = origins
        .keys()
        .filter(|path| {
            !super::config::is_config(path)
                || path.file_name().is_some_and(|name| name == MANIFEST)
                    && !inputs.detached.contains(*path)
        })
        .filter_map(|path| inputs.manifest_directory(path))
        .collect::<BTreeSet<_>>();
    let mut roots = BTreeMap::new();
    let mut discovered = BTreeMap::new();
    for directory in directories {
        if obsolete() {
            break;
        }
        if roots
            .keys()
            .any(|root: &PathBuf| directory.starts_with(root))
        {
            continue;
        }
        let Ok(Some(workspace)) = Workspace::discover_for_editor(&directory, manifest_overlays)
        else {
            continue;
        };
        let mut members = BTreeSet::new();
        for member in workspace.members.values() {
            if obsolete() {
                return (roots, discovered);
            }
            let directory = member.manifest_path.parent().unwrap();
            let sources = member
                .content
                .files
                .iter()
                .chain(&member.tests)
                .collect::<Vec<_>>();
            let open = sources
                .iter()
                .any(|(name, _)| origins.contains_key(&directory.join(name)));
            if !open && let Some((name, source)) = sources.first() {
                let path = directory.join(name);
                if inputs.owns(&path) {
                    origins.insert(path, Text::new(source.bytes.clone()));
                }
            }
            members.extend(sources.into_iter().map(|(name, _)| directory.join(name)));
        }
        roots.insert(workspace.directory.clone(), members);
        discovered.insert(directory, workspace);
    }
    (roots, discovered)
}

pub(super) struct EditorSession {
    driver: Driver,
    cache: Cache,
    pub(super) proposals: Vec<Proposals>,
    std_image: Option<Arc<CoreImage>>,
    watches: super::watch::WatchCache,
    scratch: BTreeMap<PathBuf, tempfile::TempDir>,
    resolutions: BTreeMap<PathBuf, (Captured, Arc<Resolution>)>,
    /// The shipped built-in schema sources, placed read-only for hover and
    /// definition, by module.
    built_in: Option<tempfile::TempDir>,
    built_in_sites: BTreeMap<String, BuiltIn>,
}

type BuiltIn = (Arc<Sites>, Vec<(PathBuf, &'static str)>);

/// A config document whose root a workspace package registers.
struct Registered {
    path: PathBuf,
    root: DocumentRoot,
}

impl EditorSession {
    pub(super) fn new(compiler: hirsel_core_ids::CompilerIdentity) -> Self {
        Self {
            driver: Driver::new(compiler),
            cache: Cache::default(),
            proposals: Vec::new(),
            std_image: None,
            watches: super::watch::WatchCache::default(),
            scratch: BTreeMap::new(),
            resolutions: BTreeMap::new(),
            built_in: None,
            built_in_sites: BTreeMap::new(),
        }
    }

    pub(super) fn check(
        &mut self,
        inputs: EditorInputs,
        obsolete: impl Fn() -> bool,
    ) -> EditorSnapshot {
        self.check_with_resolver(inputs, obsolete, Resolution::resolve_tests)
    }

    pub(super) fn check_with_resolver(
        &mut self,
        inputs: EditorInputs,
        obsolete: impl Fn() -> bool,
        mut resolve: impl FnMut(
            Workspace,
            PackageSources,
            bool,
        ) -> Result<Resolution, Box<dyn std::error::Error>>,
    ) -> EditorSnapshot {
        self.proposals.clear();
        let mut snapshot = EditorSnapshot::open_documents(inputs);
        let mut discovered = snapshot.seed_workspaces(&obsolete);
        let mut active_roots = BTreeSet::new();
        let mut groups = BTreeMap::<Option<PathBuf>, BTreeSet<PathBuf>>::new();
        let mut registered = BTreeMap::<PathBuf, Vec<Registered>>::new();
        let configs: Vec<(PathBuf, Text)> = snapshot
            .origins
            .iter()
            .filter(|(path, _)| config::is_config(path))
            .map(|(path, text)| (path.clone(), text.clone()))
            .collect();
        for (path, text) in configs {
            if obsolete() {
                return snapshot;
            }
            let root = data_check::document_root(&text.bytes);
            match data_check::select(&path, root.as_ref()) {
                Selection::BuiltIn(schemas) => {
                    let sites = root
                        .as_ref()
                        .and_then(|root| self.built_in_sites(&mut snapshot, &path, &root.alias));
                    snapshot.diagnostics.extend(config::check(
                        &path,
                        &text,
                        &schemas,
                        sites.as_deref(),
                    ));
                    snapshot.configs.insert(
                        path.clone(),
                        ConfigSchema {
                            schemas: Schemas::BuiltIn(schemas),
                            sites,
                        },
                    );
                }
                Selection::Registered(root) => match snapshot.inputs.manifest_directory(&path) {
                    Some(directory) => {
                        groups.entry(Some(directory.clone())).or_default();
                        registered.entry(directory).or_default().push(Registered {
                            path: path.clone(),
                            root,
                        });
                    }
                    None => snapshot.diagnostics.push(config::unresolved(
                        &path,
                        &root,
                        &Unresolved::NoWorkspace(root.to_string()),
                    )),
                },
            }
            if path.file_name().is_some_and(|name| name == MANIFEST)
                && !snapshot.inputs.detached.contains(&path)
                && let Some(directory) = path.parent()
            {
                groups.entry(Some(directory.to_owned())).or_default();
            }
        }
        for (path, _) in snapshot.origins.clone() {
            if obsolete() {
                return snapshot;
            }
            if !config::is_config(&path) {
                groups
                    .entry(snapshot.inputs.manifest_directory(&path))
                    .or_default()
                    .insert(path.clone());
            }
        }
        if let Some(paths) = groups.remove(&None) {
            for path in paths {
                if obsolete() {
                    return snapshot;
                }
                if let Err(error) = self.check_detached(&path, &mut snapshot) {
                    snapshot.configuration(&path, error);
                    snapshot.syntax(&path);
                }
            }
        }
        for (directory, mut paths) in groups {
            if obsolete() {
                break;
            }
            let directory = directory.expect("standalone paths were handled");
            let manifest = directory.join(MANIFEST);
            let pending = registered.remove(&directory).unwrap_or_default();
            let discovery = match discovered.remove(&directory) {
                Some(workspace) => Ok(Some(workspace)),
                None => Workspace::discover_for_editor(&directory, &snapshot.manifest_overlays),
            };
            if obsolete() {
                return snapshot;
            }
            let workspace = match discovery {
                Ok(Some(workspace)) => workspace,
                Ok(None) => {
                    for path in &paths {
                        snapshot.syntax(path);
                    }
                    for config in &pending {
                        snapshot.diagnostics.push(config::unresolved(
                            &config.path,
                            &config.root,
                            &Unresolved::NoWorkspace(config.root.to_string()),
                        ));
                    }
                    continue;
                }
                Err(error) => {
                    snapshot.unavailable(&pending, &error.to_string());
                    snapshot.project_problem(&manifest, error, &paths);
                    continue;
                }
            };
            let mut by_member = BTreeMap::new();
            for (id, member) in &workspace.members {
                if obsolete() {
                    return snapshot;
                }
                let owned: BTreeSet<_> = paths
                    .extract_if(.., |path| {
                        let Some(relative) = path
                            .strip_prefix(member_directory(member))
                            .ok()
                            .and_then(Path::to_str)
                        else {
                            return false;
                        };
                        let Some(source) = member
                            .content
                            .files
                            .get(relative)
                            .or_else(|| member.tests.get(relative))
                        else {
                            return false;
                        };
                        let mode = if member.content.foreign.contains_key(&source.module) {
                            ParseMode::Foreign
                        } else {
                            ParseMode::Source
                        };
                        snapshot.modes.insert(path.clone(), mode);
                        true
                    })
                    .collect();
                if !owned.is_empty() {
                    by_member.insert(id.clone(), owned);
                }
            }
            for path in &paths {
                snapshot.syntax(path);
            }
            if by_member.is_empty() && pending.is_empty() {
                continue;
            }
            let root = workspace.directory.clone();
            active_roots.insert(root.clone());
            // Frozen resolution checks the lock against the effective manifest
            // graph before checking any source buffers.
            let mode = Mode::FROZEN;
            let lock_name = Lock::workspace_name(&workspace, true);
            let lock_path = root.join(lock_name);
            let refresh = if lock_name == package_lock::NAME {
                "hirsel lock ."
            } else {
                "hirsel test . --workspace"
            };
            let remedy = format!(
                "Run {refresh} in {} to refresh package analysis.",
                root.display()
            );
            if obsolete() {
                return snapshot;
            }
            let lock = match Lock::capture_tests(&workspace) {
                Ok(Some(lock)) => lock,
                Ok(None) => {
                    self.resolutions.remove(&root);
                    let message = format!("{lock_name} is missing. {remedy}");
                    snapshot.unavailable(&pending, &message);
                    snapshot.project_problem(&lock_path, message, by_member.values().flatten());
                    continue;
                }
                Err(error) => {
                    let message = format!("{error}\n{remedy}");
                    snapshot.unavailable(&pending, &message);
                    snapshot.project_problem(&lock_path, message, by_member.values().flatten());
                    continue;
                }
            };
            if obsolete() {
                return snapshot;
            }
            let resolved = self.resolve_workspace(workspace, &lock, mode, &mut resolve);
            if obsolete() {
                return snapshot;
            }
            let resolved = match resolved {
                Ok(resolved) => resolved,
                Err(error) => {
                    let message = format!(
                        "{error}\nAfter fixing the dependency error, run {refresh} in {}.",
                        root.display()
                    );
                    snapshot.unavailable(&pending, &message);
                    snapshot.project_problem(
                        &root.join(MANIFEST),
                        message,
                        by_member.values().flatten(),
                    );
                    continue;
                }
            };
            if let Err(error) = Lock::compare_captured(&resolved, mode, Some(&lock)) {
                let message = format!("{error}\n{remedy}");
                snapshot.unavailable(&pending, &message);
                snapshot.project_problem(&lock_path, message, by_member.values().flatten());
                continue;
            }
            let mut bound = BTreeMap::<Id, Vec<(Registered, DefPath)>>::new();
            for config in pending {
                if obsolete() {
                    return snapshot;
                }
                match registered_binding(&resolved.workspace, &snapshot, &config) {
                    Ok(binding) => {
                        by_member.entry(binding.member.clone()).or_default();
                        bound
                            .entry(binding.member)
                            .or_default()
                            .push((config, binding.function));
                    }
                    Err(unresolved) => snapshot.diagnostics.push(config::unresolved(
                        &config.path,
                        &config.root,
                        &unresolved,
                    )),
                }
            }
            for (member, paths) in by_member {
                if obsolete() {
                    return snapshot;
                }
                let configs = bound.remove(&member).unwrap_or_default();
                match self.check_member(&resolved, &member, &paths, &mut snapshot) {
                    Ok(product) => {
                        for (config, function) in configs {
                            if obsolete() {
                                return snapshot;
                            }
                            snapshot
                                .read_registered(&resolved, &member, &product, config, &function);
                        }
                    }
                    Err(error) => {
                        let configs: Vec<_> =
                            configs.into_iter().map(|(config, _)| config).collect();
                        snapshot.unavailable(&configs, &error.to_string());
                        snapshot.project_problem(
                            &resolved.workspace.members[&member].manifest_path,
                            error,
                            &paths,
                        );
                    }
                }
            }
        }
        if !obsolete() {
            self.resolutions
                .retain(|root, _| active_roots.contains(root));
        }
        if !obsolete() {
            super::watch::populate_watch_hints(
                &mut self.driver,
                &mut self.std_image,
                &mut self.watches,
                &mut snapshot,
            );
        }
        snapshot
    }

    fn resolve_workspace(
        &mut self,
        workspace: Workspace,
        lock: &Captured,
        mode: Mode,
        resolve: impl FnOnce(
            Workspace,
            PackageSources,
            bool,
        ) -> Result<Resolution, Box<dyn std::error::Error>>,
    ) -> Result<Arc<Resolution>, Box<dyn std::error::Error>> {
        let root = workspace.directory.clone();
        let entry = self.resolutions.entry(root);
        let (_, resolution) = match entry {
            Entry::Occupied(mut entry)
                if entry.get().0 == *lock && entry.get().1.workspace.same_manifests(&workspace) =>
            {
                let (_, resolution) = entry.get_mut();
                Arc::get_mut(resolution)
                    .expect("only this editor session retains the resolution between checks")
                    .refresh_editor_sources(workspace)?;
                entry.into_mut()
            }
            entry => {
                let store = PackageSources::with_transport(None, mode.transport())?;
                let resolution = Arc::new(resolve(workspace, store, mode.offline)?);
                entry.insert_entry((lock.clone(), resolution)).into_mut()
            }
        };
        Ok(Arc::clone(resolution))
    }

    fn check_detached(&mut self, path: &Path, snapshot: &mut EditorSnapshot) -> io::Result<()> {
        let directory = path
            .parent()
            .expect("a source file has a containing directory");
        let scratch = self.scratch(&snapshot.inputs, directory)?;
        let sources = scratch.join("sources");
        let mut request = CheckRequest::library_request(None, &scratch.join("detached"))?;
        let package = hirsel_core_driver::package("local/app");
        let module = path
            .file_stem()
            .expect("a source file has a stem")
            .to_string_lossy();
        if module == "main" {
            request.entry = DefPath::from_full("local/app@1/main/main");
        }
        let name = path
            .file_name()
            .expect("a source file has a name")
            .to_string_lossy()
            .into_owned();
        let text = snapshot.origins[path].clone();
        request.inputs.packages.push(PackageManifest {
            comptime: Default::default(),
            package: package.clone(),
            sources: vec![ModuleSource {
                package_path: None,
                file: path.to_owned(),
                modules: vec![module.into_owned()],
                signatures: false,
                foreign: None,
                captured: Some(CapturedSource {
                    bytes: text.bytes.clone(),
                    name: Some(name.clone()),
                    on_disk: true,
                    test: false,
                }),
            }],
            dependencies: vec![
                request.inputs.core.clone(),
                hirsel_core_driver::package("std"),
            ],
            namespace: None,
            toolchain: false,
        });
        let origins = InputOrigins::from([(
            (package, name),
            Origin {
                path: path.to_owned(),
                text,
            },
        )]);
        let product = self.check_request(
            request,
            origins,
            &BTreeSet::from([path.to_owned()]),
            Project::Detached(path),
            &sources,
            snapshot,
        )?;
        if let Some(refusal) = product.authority_refusal() {
            snapshot.configuration(path, refusal);
        }
        Ok(())
    }

    fn scratch(&mut self, inputs: &EditorInputs, directory: &Path) -> io::Result<&Path> {
        let scratch = match self.scratch.entry(directory.to_owned()) {
            std::collections::btree_map::Entry::Occupied(entry) => entry.into_mut(),
            std::collections::btree_map::Entry::Vacant(entry) => {
                entry.insert(private_store(inputs, directory)?)
            }
        };
        Ok(scratch.path())
    }

    fn check_member(
        &mut self,
        resolved: &Resolution,
        member: &Id,
        wanted: &BTreeSet<PathBuf>,
        snapshot: &mut EditorSnapshot,
    ) -> io::Result<Arc<CheckProduct>> {
        let app = resolved.package_dir(
            member,
            true,
            hirsel_core_driver::installation::installed_packages,
        )?;
        let workspace = &resolved.workspace;
        let scratch = self.scratch(&snapshot.inputs, &workspace.directory)?;
        let store = scratch
            .join("check")
            .join(ContentHash::of_bytes(member.to_string().as_bytes()).to_string());
        let sources = scratch.join("sources");
        // Registered image opens may sweep their store. Bundled library sources
        // keep the editor's analysis outside the regular build caches.
        let mut request = CheckRequest::from_app(app, None, &store)?;

        let mut origins = InputOrigins::new();
        for (id, local) in &workspace.members {
            let Some(package) = request
                .inputs
                .packages
                .iter_mut()
                .find(|package| package.package == id.compiler_id())
            else {
                continue;
            };
            let directory = member_directory(local);
            let prefix = format!("{id}/");
            for source in &mut package.sources {
                let Some(capture) = &mut source.captured else {
                    continue;
                };
                let Some(name) = &capture.name else { continue };
                let file = if id == member {
                    name.as_str()
                } else {
                    name.strip_prefix(&prefix)
                        .expect("a dependency source has a package prefix")
                };
                let path = directory.join(file);
                let text = match snapshot.inputs.overlay.get(&path) {
                    Some(document) if snapshot.inputs.owns(&path) => {
                        capture.bytes = document.text.bytes.clone();
                        document.text.clone()
                    }
                    _ => Text::new(capture.bytes.clone()),
                };
                origins.insert(
                    (package.package.clone(), name.clone()),
                    Origin { path, text },
                );
            }
        }
        let product = self.check_request(
            request,
            origins,
            wanted,
            Project::Workspace(resolved),
            &sources,
            snapshot,
        )?;
        snapshot.authority_problem(
            workspace,
            &workspace.members[member].manifest_path,
            &product,
        );
        Ok(product)
    }

    pub(super) fn verify(&mut self, obsolete: impl Fn() -> bool) -> Verdicts {
        code_actions::verify(
            std::mem::take(&mut self.proposals),
            &mut self.driver,
            &self.cache,
            obsolete,
        )
    }

    fn check_request(
        &mut self,
        mut request: CheckRequest,
        mut origins: InputOrigins,
        wanted: &BTreeSet<PathBuf>,
        project: Project<'_>,
        sources: &Path,
        snapshot: &mut EditorSnapshot,
    ) -> io::Result<Arc<CheckProduct>> {
        let mut check = Check::default();
        check.rename_base = self.bundled_headers(&mut request, sources)?;
        for package in &mut request.inputs.packages {
            let root = package
                .namespace
                .as_ref()
                .and_then(|namespace| namespace.root)
                .unwrap_or_else(|| {
                    ContentHash::of_parts(
                        "hirsel.editor-supplied-source.v1",
                        [
                            package.package.name.as_bytes(),
                            package.package.version.as_bytes(),
                        ],
                    )
                });
            for source in &mut package.sources {
                let mode = source.mode();
                let Some(capture) = &mut source.captured else {
                    continue;
                };
                let name = capture
                    .name
                    .get_or_insert_with(|| source.file.to_string_lossy().into_owned());
                let key = (package.package.clone(), name.clone());
                if origins.contains_key(&key) {
                    continue;
                }
                let Some(path) =
                    immutable_path(sources, root, ContentHash::of_bytes(&capture.bytes), name)
                else {
                    continue;
                };
                snapshot.modes.insert(path.clone(), mode);
                snapshot.immutable.insert(path.clone());
                origins.insert(
                    key,
                    Origin {
                        path,
                        text: Text::new(capture.bytes.clone()),
                    },
                );
            }
        }
        request.capture_sources()?;
        let product = self
            .driver
            .check_for_editor(request.clone(), &mut self.cache, &mut check)?;
        let stats = check.stats(&self.cache);
        snapshot.stats.parse_hits += stats.parse_hits;
        snapshot.stats.parse_misses += stats.parse_misses;
        snapshot.stats.parsed_bytes += stats.parsed_bytes;
        snapshot.stats.body_hits += stats.body_hits;
        snapshot.stats.body_checks += stats.body_checks;
        snapshot.stats.retained_bytes = stats.retained_bytes;
        snapshot.project_diagnostics(&product, &origins, wanted, sources)?;
        snapshot.origins.extend(
            origins
                .values()
                .map(|origin| (origin.path.clone(), origin.text.clone())),
        );
        let graph = snapshot.graphs.len();
        if code_actions::collect(
            &product,
            &origins,
            wanted,
            &snapshot.immutable,
            &mut snapshot.fixes,
            graph,
        ) {
            self.proposals.push(Proposals {
                graph,
                request,
                product: Arc::clone(&product),
            });
        }
        snapshot.retain(&product, &check, &origins, wanted, project, sources);
        Ok(product)
    }

    /// The built-in module's schema sources, placed once per session outside
    /// every workspace, and entered read-only in this snapshot.
    fn built_in_sites(
        &mut self,
        snapshot: &mut EditorSnapshot,
        near: &Path,
        module: &str,
    ) -> Option<Arc<Sites>> {
        if !self.built_in_sites.contains_key(module) {
            if self.built_in.is_none() {
                self.built_in = private_store(&snapshot.inputs, near.parent()?).ok();
            }
            let directory = self.built_in.as_ref()?.path().join("schemas");
            let (sites, placed) = Sites::built_in(module, &directory)?;
            self.built_in_sites
                .insert(module.to_owned(), (Arc::new(sites), placed));
        }
        let (sites, placed) = &self.built_in_sites[module];
        for (path, text) in placed {
            snapshot.immutable.insert(path.clone());
            snapshot.modes.insert(path.clone(), ParseMode::Source);
            snapshot
                .origins
                .entry(path.clone())
                .or_insert_with(|| Text::new(text.as_bytes().into()));
        }
        Some(Arc::clone(sites))
    }

    fn bundled_headers(
        &mut self,
        request: &mut CheckRequest,
        sources: &Path,
    ) -> io::Result<Option<Arc<NameIndex>>> {
        if !request
            .inputs
            .packages
            .iter()
            .any(|p| p.package == hirsel_core_driver::package("std"))
        {
            return Ok(None);
        }
        // Check toolchain bodies when building the library product. Editor facts
        // are collected only for the sources in the current request's overlay.
        if self.std_image.is_none() {
            self.std_image = Some(
                PackageProduct::bundled_std(
                    self.driver.compiler,
                    &sources.with_file_name("std"),
                    &mut Meter::new(false),
                )?
                .image,
            );
        }
        let image = Arc::clone(self.std_image.as_ref().unwrap());
        if !request.use_image(Arc::clone(&image))? {
            return Err(io::Error::other(
                "toolchain image does not match the requested libraries",
            ));
        }

        let index = image.overlay_index(&request.inputs)?;
        Ok(Some(Arc::new(index)))
    }
}

impl EditorSnapshot {
    /// Registered documents whose schema package cannot be read: each gets
    /// its own diagnostic, never a previous generation's verdict.
    fn unavailable(&mut self, configs: &[Registered], why: &str) {
        for config in configs {
            self.diagnostics
                .push(config::unavailable(&config.path, &config.root, why));
        }
    }

    /// Read a registered document with the witness its member's checked
    /// product builds, over the editor's unsaved schema sources.
    fn read_registered(
        &mut self,
        resolved: &Resolution,
        member: &Id,
        product: &CheckProduct,
        config: Registered,
        function: &DefPath,
    ) {
        let descriptor = match data_check::witness(product, function) {
            Ok(descriptor) => descriptor,
            Err(why) => {
                self.unavailable(std::slice::from_ref(&config), &why);
                return;
            }
        };
        let local = &resolved.workspace.members[member];
        let package = member.compiler_id();
        let mut sites = Sites::default();
        for (name, source) in &local.content.files {
            let path = member_directory(local).join(name);
            let mut modules = vec![format!(
                "{}@{}/{}",
                package.name,
                package.version,
                source.module.join(".")
            )];
            if source.module == function.0.modules {
                modules.push(config.root.alias.clone());
            }
            let text = self
                .origins
                .get(&path)
                .map_or_else(|| source.bytes.to_vec(), |text| text.bytes.to_vec());
            if let Ok(text) = std::str::from_utf8(&text) {
                sites.add(path, text, &modules);
            }
        }
        let sites = Arc::new(sites);
        let text = self.origins[&config.path].clone();
        self.diagnostics.extend(config::check(
            &config.path,
            &text,
            &[&descriptor],
            Some(&sites),
        ));
        self.configs.insert(
            config.path,
            ConfigSchema {
                schemas: Schemas::Registered(Arc::new(descriptor)),
                sites: Some(sites),
            },
        );
    }
}

/// The witness function a workspace registers for a document's root, read
/// from the editor's text of its source when unsaved.
fn registered_binding(
    workspace: &Workspace,
    snapshot: &EditorSnapshot,
    config: &Registered,
) -> Result<Binding, Unresolved> {
    let binding = data_check::registration(workspace, &config.root, None, None, &config.path)?;
    let member = &workspace.members[&binding.member];
    let (name, source) = data_check::binding_source(member, &binding.function)?;
    let path = member_directory(member).join(name);
    let bytes = match snapshot.inputs.overlay.get(&path) {
        Some(document) if snapshot.inputs.owns(&path) => document.text.bytes.to_vec(),
        _ => source.bytes.to_vec(),
    };
    let text = std::str::from_utf8(&bytes).map_err(|_| {
        Unresolved::Inaccessible(
            binding.function.to_string(),
            "its source is not UTF-8".into(),
        )
    })?;
    data_check::check_binding(text, &binding.function, &config.root)?;
    Ok(binding)
}

fn member_directory(member: &Member) -> &Path {
    member
        .manifest_path
        .parent()
        .expect("a manifest has a containing directory")
}

fn private_store(inputs: &EditorInputs, workspace: &Path) -> io::Result<tempfile::TempDir> {
    super::watch::private_store(workspace, inputs.folders.as_ref())
}
