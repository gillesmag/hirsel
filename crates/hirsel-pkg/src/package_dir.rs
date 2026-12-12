//! A package directory and the manifest beside its sources (PROG-3, PROG-4):
//! the package, the entry that names `main`, and its tests' run
//! configuration. A directory without a manifest is the directory
//! convention: package `app`, one module per file, `main` in `main`.
use hirsel_config_schema::pkg_v1 as cfg;
pub mod grants;
use crate::package_content::{Content, Id, PackageArchive, Root, Source};
pub use grants::Grants;
use hirsel_core_ids::{DefPath, PackageId};
use hirsel_core_resolve::{ForeignModuleCapture, ModuleSource, PackageManifest};
use std::collections::BTreeMap;
use std::io;
use std::path::{Component, Path, PathBuf};

pub const MANIFEST: &str = "hirsel.hcfg";

/// A decoded `C`'s bindings by alias.
fn content_bindings(content: &Content) -> Vec<(&str, &Id)> {
    content
        .bindings
        .iter()
        .map(|(alias, (id, _))| (alias.as_str(), id))
        .collect()
}

/// A directory grant that resolves inside the run's own working directory:
/// relative, never climbing out of it.
pub fn private_directory(path: &str) -> bool {
    let path = hirsel_core_ids::launch::read_only_dir_path(path).unwrap_or(path);
    Path::new(path)
        .components()
        .all(|c| matches!(c, Component::CurDir | Component::Normal(_)))
}

/// The catalog inputs for a test run's class child.
#[derive(Clone, Debug, Default, serde::Deserialize, serde::Serialize)]
pub struct PlaceSeed {
    pub key: Vec<u8>,
    pub body: Vec<u8>,
}

#[derive(Clone, serde::Serialize)]
struct Run {
    place_seed: Option<PlaceSeed>,
    open_places: Vec<String>,
    sealed_creds: BTreeMap<String, PathBuf>,
    limit: u64,
    grants: Grants,
}

/// Each test's root limit and grants (PROG-4): one run for the package's
/// tests, any part of which a named test's own run replaces. Of these a
/// test is granted only what its parameters take; the launch masks the rest.
#[derive(Clone, serde::Serialize)]
pub struct TestRuns {
    #[serde(skip)]
    from_manifest: bool,
    package: Run,
    named: BTreeMap<DefPath, Run>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub fixtures: BTreeMap<String, String>,
}

impl TestRuns {
    /// The command line's configuration, for a package that declares none.
    pub fn given(limit: u64, grants: Grants) -> Self {
        Self {
            from_manifest: false,
            package: Run {
                limit,
                grants,
                place_seed: None,
                open_places: Vec::new(),
                sealed_creds: BTreeMap::new(),
            },
            named: BTreeMap::new(),
            fixtures: BTreeMap::new(),
        }
    }

    pub fn from_manifest(&self) -> bool {
        self.from_manifest
    }

    pub fn for_test(&self, test: &DefPath) -> (u64, &Grants) {
        let run = self.named.get(test).unwrap_or(&self.package);
        (run.limit, &run.grants)
    }

    pub fn has_named(&self, test: &DefPath) -> bool {
        self.named.contains_key(test)
    }

    /// Apply a placement policy to the default and every named run.
    pub fn try_grants<E>(
        &mut self,
        mut bind: impl FnMut(&mut Grants) -> Result<(), E>,
    ) -> Result<(), E> {
        bind(&mut self.package.grants)?;
        self.named
            .values_mut()
            .try_for_each(|run| bind(&mut run.grants))
    }

    pub fn place_seed(&self, test: &DefPath) -> Option<&PlaceSeed> {
        self.named.get(test)?.place_seed.as_ref()
    }

    pub fn open_places(&self, test: &DefPath) -> &[String] {
        self.named
            .get(test)
            .map_or(&[], |run| run.open_places.as_slice())
    }

    pub fn sealed_creds(&self, test: &DefPath) -> Option<&BTreeMap<String, PathBuf>> {
        self.named
            .get(test)
            .filter(|run| !run.sealed_creds.is_empty())
            .map(|run| &run.sealed_creds)
    }

    /// A configuration naming a test the package does not have is refused.
    pub fn check_names(&self, tests: &std::collections::BTreeSet<&DefPath>) -> Result<(), String> {
        match self.named.keys().find(|name| !tests.contains(name)) {
            Some(name) => Err(format!(
                "the package's test configuration names {name}, which is not one of its tests"
            )),
            None => Ok(()),
        }
    }
}

pub fn module_path(module: &str) -> Option<Vec<String>> {
    let mut symbols = hirsel_core_syntax::Symbols::default();
    let names: Vec<_> = module.split('.').collect();
    names
        .iter()
        .all(|name| {
            let lexed = hirsel_core_syntax::lex(name, &mut symbols);
            lexed.diagnostics.is_empty()
                && lexed.tokens.first().is_some_and(|token| {
                    token.kind == hirsel_core_syntax::TokenKind::Ident
                        && token.span.start == 0
                        && token.span.end as usize == name.len()
                })
        })
        .then(|| names.into_iter().map(str::to_owned).collect())
}

pub fn path_rule(path: &str, suffix: &str) -> Result<(), String> {
    if path.len() > 1024 {
        return Err("path over 1024 bytes".into());
    }
    for component in path.split('/') {
        if component.len() > 255 {
            return Err("component over 255 bytes".into());
        }
        let mut bytes = component.bytes();
        let first = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
        if !bytes.next().is_some_and(first) || !bytes.all(|b| first(b) || b".-".contains(&b)) {
            return Err(format!("bad component {component:?}"));
        }
    }
    if !path.ends_with(suffix) {
        return Err(format!("does not end in {suffix}"));
    }
    Ok(())
}

/// The selected package's `[program]` run configuration, read only for the
/// package a command builds: never a dependency's.
pub struct ProgramGrants {
    grants: Grants,
}

fn manifest_base_dir(manifest_path: &Path) -> io::Result<Option<PathBuf>> {
    let Some(base) = manifest_path.parent() else {
        return Ok(None);
    };
    Ok(Some(if base.as_os_str().is_empty() {
        std::env::current_dir()?
    } else {
        std::path::absolute(base)?
    }))
}

fn resolve_test_secret_files(grants: &mut Grants, manifest_path: &Path) -> io::Result<()> {
    let Some(base) = manifest_base_dir(manifest_path)? else {
        return Ok(());
    };
    for grant in &mut grants.secrets {
        if let hirsel_core_net::SecretSource::File(raw) = grant.source() {
            let candidate = Path::new(raw);
            if candidate.is_relative() {
                let resolved = base.join(candidate);
                let text = resolved
                    .into_os_string()
                    .into_string()
                    .map_err(|_| io::Error::other("secret source path is not UTF-8"))?;
                if !grant.set_file_path(text) {
                    return Err(io::Error::other("resolved secret source path is invalid"));
                }
            }
        }
    }
    Ok(())
}

impl TestRuns {
    pub fn from_config(config: &cfg::Tests, path: &Path) -> io::Result<Self> {
        let refuse = |message: String| io::Error::other(format!("{}: {message}", path.display()));
        let mut package_grants = grants::decode(config.grants.iter().cloned()).map_err(refuse)?;
        resolve_test_secret_files(&mut package_grants, path)?;
        let package = Run {
            place_seed: None,
            open_places: Vec::new(),
            sealed_creds: BTreeMap::new(),
            limit: config
                .root_limit
                .map(|value| hirsel_config_schema::launch::TEST_ROOT.check(value))
                .transpose()
                .map_err(refuse)?
                .unwrap_or(hirsel_config_schema::launch::TEST_DEFAULT_ROOT),
            grants: package_grants,
        };
        let base_dir = manifest_base_dir(path)?;
        let mut named = BTreeMap::new();
        for (name, run) in &config.runs {
            let test = DefPath::from_full(name)
                .ok_or_else(|| refuse(format!("invalid test path {name}")))?;
            let mut grants = match &run.grant_change {
                None => package.grants.clone(),
                Some(cfg::GrantChange::ReplaceAll(all)) => {
                    grants::decode(all.iter().cloned()).map_err(refuse)?
                }
                Some(cfg::GrantChange::Add(extra)) => {
                    let mut grants = config.grants.clone();
                    for grant in extra {
                        if !grants.contains(grant) {
                            grants.push(grant.clone());
                        }
                    }
                    grants::decode(grants).map_err(refuse)?
                }
                Some(cfg::GrantChange::Remove(removed)) => grants::decode(
                    config
                        .grants
                        .iter()
                        .filter(|grant| !removed.contains(grant))
                        .cloned(),
                )
                .map_err(refuse)?,
                Some(cfg::GrantChange::ReplaceDirs(dirs)) => {
                    let mut next = package.grants.clone();
                    next.directories = dirs
                        .iter()
                        .cloned()
                        .map(grants::directory)
                        .collect::<Result<_, _>>()
                        .map_err(refuse)?;
                    next
                }
                Some(cfg::GrantChange::ReplaceNonDir(other)) => {
                    let mut next = grants::decode(other.iter().cloned().map(grants::non_dir))
                        .map_err(refuse)?;
                    next.directories.clone_from(&package.grants.directories);
                    next
                }
            };
            resolve_test_secret_files(&mut grants, path)?;
            let mut open_places = Vec::new();
            if let Some(names) = &run.open_places {
                for param in names {
                    if param.is_empty() {
                        return Err(refuse(format!(
                            "open_places for {name} contains an empty parameter name"
                        )));
                    }
                    if open_places.contains(param) {
                        return Err(refuse(format!(
                            "open_places for {name} names parameter {param:?} more than once"
                        )));
                    }
                    open_places.push(param.clone());
                }
            }
            let mut sealed_creds = BTreeMap::new();
            if let Some(entries) = &run.sealed_creds {
                for (param, file) in entries {
                    if param.is_empty() {
                        return Err(refuse(format!(
                            "sealed_creds for {name} contains an empty parameter name"
                        )));
                    }
                    if file.is_empty() {
                        return Err(refuse(format!(
                            "sealed_creds for {name} has an empty fixture path for {param:?}"
                        )));
                    }
                    let Some(grant) = grants.creds.iter().find(|g| g.parameter() == param) else {
                        return Err(refuse(format!(
                            "sealed_creds for {name} names {param:?}, which has no Cred grant"
                        )));
                    };
                    if !matches!(grant.source(), hirsel_core_net::CredSource::Sealed(_)) {
                        return Err(refuse(format!(
                            "sealed_creds for {name} names {param:?}, whose Cred source is not sealed:"
                        )));
                    }
                    let candidate = Path::new(file);
                    let resolved = if candidate.is_relative() {
                        match &base_dir {
                            Some(base) => base.join(candidate),
                            None => candidate.to_path_buf(),
                        }
                    } else {
                        candidate.to_path_buf()
                    };
                    if sealed_creds.insert(param.clone(), resolved).is_some() {
                        return Err(refuse(format!(
                            "sealed_creds for {name} names parameter {param:?} more than once"
                        )));
                    }
                }
            }
            named.insert(
                test,
                Run {
                    place_seed: run.place_seed.as_ref().map(|seed| PlaceSeed {
                        key: seed.key.clone(),
                        body: seed.body.clone(),
                    }),
                    open_places,
                    sealed_creds,
                    limit: run
                        .root_limit
                        .map(|value| hirsel_config_schema::launch::TEST_RUN_ROOT.check(value))
                        .transpose()
                        .map_err(refuse)?
                        .unwrap_or(package.limit),
                    grants,
                },
            );
        }
        Ok(Self {
            from_manifest: true,
            package,
            named,
            fixtures: BTreeMap::new(),
        })
    }
}

pub struct PackageDir {
    pub package: PackageManifest,
    pub dependencies: Vec<PackageManifest>,
    pub entry: DefPath,
    pub manifest: Option<PathBuf>,
    pub tests: Option<TestRuns>,
    /// The selected package's refusal cases, when its tests are requested.
    pub refusal_cases: Vec<crate::package_workspace::RefusalCase>,
    pub program: Option<ProgramGrants>,
    pub launch: crate::package_manifest::ManifestLaunch,
}

impl PackageDir {
    pub fn convention(dir: &Path) -> io::Result<Self> {
        let mut package = PackageManifest::directory(dir, PackageId::v1("local/app"), false)?;
        package
            .dependencies
            .extend([PackageId::v1("core"), PackageId::v1("std")]);
        Ok(Self {
            package,
            dependencies: Vec::new(),
            entry: DefPath::from_full("local/app@1/main/main").unwrap(),
            manifest: None,
            tests: None,
            refusal_cases: Vec::new(),
            program: None,
            launch: Default::default(),
        })
    }

    fn archive_entry(id: &Id) -> DefPath {
        DefPath::from_full(&format!("{id}/main/main")).expect("a validated package identity")
    }

    pub fn from_archive(
        archive: &PackageArchive,
        installed: impl Fn() -> io::Result<Option<crate::installed::InstalledPackages>>,
    ) -> io::Result<Self> {
        let head = &archive.entries[&archive.head].content;
        let manifest = |content: &Content, root| {
            Self::manifest_from_content(
                content,
                Some(&head.id),
                Some(root),
                content_bindings(content),
                None,
            )
        };
        let mut roots = BTreeMap::new();
        let mut dependencies = Vec::new();
        let mut bound = Vec::new();
        for (root, library) in &archive.entries {
            let content = &library.content;
            bound.extend(
                content
                    .edges()
                    .into_iter()
                    .filter_map(|(id, root)| root.is_none().then_some(id)),
            );
            if let Some(previous) = roots.insert(&content.id, root) {
                return Err(io::Error::other(format!(
                    "{} is bound to both {previous} and {root}",
                    content.id
                )));
            }
            if *root != archive.head {
                dependencies.push(manifest(content, *root));
            }
        }
        let (toolchain, pinned) =
            crate::package_content::toolchain_supply(bound).map_err(io::Error::other)?;
        for (root, library) in &pinned {
            let content = &library.content;
            match roots.insert(&content.id, root) {
                Some(previous) if previous == root => {}
                Some(previous) => {
                    return Err(io::Error::other(format!(
                        "{} is bound to both {previous} and {root}",
                        content.id
                    )));
                }
                None => dependencies.push(manifest(content, *root)),
            }
        }
        for id in &toolchain {
            if let Some(root) = roots.get(id) {
                let library = (archive.entries.get(*root))
                    .or_else(|| pinned.get(*root))
                    .map(|library| &library.content);
                let by = (archive.entries.values())
                    .map(|library| &library.content)
                    .find(|content| content.edges().get(id).is_some_and(Option::is_none))
                    .map(|content| format!("{} {}", content.id, content.version))
                    .or_else(|| {
                        toolchain
                            .iter()
                            .find(|package| {
                                crate::package_content::toolchain_bindings(package).is_some_and(
                                    |bindings| bindings.get(id).is_some_and(Option::is_none),
                                )
                            })
                            .map(|package| format!("the toolchain package {package}"))
                    })
                    .unwrap_or_else(|| "the toolchain".into());
                let version =
                    library.map_or(String::new(), |content| format!(" {}", content.version));
                return Err(io::Error::other(format!(
                    "{id} is bound both to the toolchain, by {by}, and to the published library \
                     {root}{version}; an archive binds each package one way, so republish {} with \
                     {id} bound only to the toolchain or only to {root}",
                    head.id
                )));
            }
            dependencies.push(Self::toolchain_dependency(id, &installed)?);
        }
        Ok(Self {
            package: manifest(head, archive.head),
            dependencies,
            entry: Self::archive_entry(&head.id),
            manifest: None,
            tests: None,
            refusal_cases: Vec::new(),
            program: None,
            launch: Default::default(),
        })
    }

    /// The packages the toolchain supplies to a selection binding `bound`: each toolchain
    /// package it reaches, and each published package those pin with everything that binds,
    /// from the toolchain's vendored store.
    pub fn toolchain_dependencies<'a>(
        bound: impl IntoIterator<Item = &'a Id>,
        installed: impl Fn() -> io::Result<Option<crate::installed::InstalledPackages>>,
    ) -> io::Result<Vec<PackageManifest>> {
        let (toolchain, pinned) =
            crate::package_content::toolchain_supply(bound.into_iter().cloned().collect())
                .map_err(io::Error::other)?;
        let mut dependencies: Vec<_> = pinned
            .iter()
            .map(|(root, library)| {
                let content = &library.content;
                Self::manifest_from_content(
                    content,
                    None,
                    Some(*root),
                    content_bindings(content),
                    None,
                )
            })
            .collect();
        for id in toolchain {
            dependencies.push(Self::toolchain_dependency(&id, &installed)?);
        }
        Ok(dependencies)
    }

    /// A toolchain package built as a program by name (`hirsel build telemetry@1`): the
    /// installation's own archive, never a copy of its files, so what the toolchain alone
    /// is admitted to supply stays admitted. `--entry` selects the definition.
    pub fn toolchain_program(
        name: &str,
        installed: impl Fn() -> io::Result<Option<crate::installed::InstalledPackages>>,
    ) -> io::Result<Option<Self>> {
        let Some(id) = name.split_once('@').and_then(|(name, major)| {
            let major = major.parse().ok()?;
            let id = Id {
                name: name.into(),
                major,
            };
            crate::package_content::toolchain_bindings(&id).map(|_| id)
        }) else {
            return Ok(None);
        };
        let content = crate::installed::InstalledPackages::read(&id, &installed)?;
        let mut package = Self::manifest_from_content(
            &content,
            Some(&id),
            None,
            content_bindings(&content),
            None,
        );
        package.toolchain = true;
        let bound: Vec<Id> = content
            .edges()
            .into_iter()
            .filter_map(|(id, root)| root.is_none().then_some(id))
            .collect();
        let dependencies = Self::toolchain_dependencies(&bound, &installed)?;
        Ok(Some(Self {
            package,
            dependencies,
            entry: Self::archive_entry(&id),
            manifest: None,
            tests: None,
            refusal_cases: Vec::new(),
            program: None,
            launch: Default::default(),
        }))
    }

    /// Capture a host-supplied dependency with its package-relative source names.
    pub fn toolchain_dependency(
        id: &Id,
        installed: impl FnOnce() -> io::Result<Option<crate::installed::InstalledPackages>>,
    ) -> io::Result<PackageManifest> {
        let content = crate::installed::InstalledPackages::read(id, installed)?;
        let mut package =
            Self::manifest_from_content(&content, None, None, content_bindings(&content), None);
        package.toolchain = true;
        Ok(package)
    }

    /// Convert canonical package content to compiler inputs. `bindings` are
    /// the effective aliases and identities. Each selected package supplies its own stamp.
    fn manifest_from_content<'a>(
        content: &Content,
        selected: Option<&Id>,
        root: Option<Root>,
        bindings: impl IntoIterator<Item = (&'a str, &'a Id)>,
        tests: Option<&BTreeMap<String, Source>>,
    ) -> PackageManifest {
        use hirsel_core_ids::ContentHash;
        use hirsel_core_resolve::{CapturedSource, PackageNamespace};

        let sources = content
            .files
            .iter()
            .map(|row| (row, false))
            .chain(
                tests
                    .into_iter()
                    .flat_map(|tests| tests.iter().map(|row| (row, true))),
            )
            .map(|((file, source), test)| {
                let logical = if selected == Some(&content.id) {
                    file.clone()
                } else {
                    format!("{}/{file}", content.id)
                };
                ModuleSource {
                    package_path: Some(file.clone()),
                    foreign: content
                        .foreign
                        .get(&source.module)
                        .map(ForeignModuleCapture::containment),
                    file: PathBuf::from(&logical),
                    modules: source.module.clone(),
                    signatures: false,
                    captured: Some(CapturedSource {
                        bytes: source.bytes.clone(),
                        name: Some(logical),
                        on_disk: false,
                        test,
                    }),
                }
            })
            .collect();
        let mut dependencies = vec![PackageId::v1("core")];
        let mut aliases = BTreeMap::new();
        for (alias, id) in bindings {
            let id = id.compiler_id();
            aliases.insert(alias.to_owned(), id.clone());
            // Two aliases of one identity name one package (section 1).
            if !dependencies.contains(&id) {
                dependencies.push(id);
            }
        }
        PackageManifest {
            comptime: content.comptime,
            namespace: Some(PackageNamespace {
                version: Some(content.version.to_string()),
                authority: Vec::new(),
                root: root.map(|root| ContentHash(root.0)),
                foreign: content.foreign_stamp(),
                foreign_inputs: content.foreign.clone(),
                program_exports: BTreeMap::new(),
                stated_loops: false,
                published_sources: root.map(|_| {
                    ContentHash::of_parts(
                        "hirsel.published-sources.v1",
                        content.files.iter().flat_map(|(path, source)| {
                            // Module components are nonempty. The empty part terminates the list.
                            std::iter::once(path.as_bytes())
                                .chain(source.module.iter().map(String::as_bytes))
                                .chain([&[][..], source.bytes.as_ref()])
                        }),
                    )
                }),
                aliases,
                test_aliases: Default::default(),
            }),
            package: content.id.compiler_id(),
            dependencies,
            sources,
            toolchain: false,
        }
    }

    /// R3: the grants and root limit of a `build`, `publish` or `run`. A package
    /// that declares `[program]` grants takes them from there alone, and the
    /// command line may add only Foreign and Exec grants, as for `[tests]`.
    pub fn program_grants(&mut self, command: &str, grants: &mut Grants) -> Result<(), String> {
        if !matches!(command, "build" | "run") {
            return Ok(());
        }
        let Some(program) = self.program.take() else {
            if !grants.loader_pools.is_empty() {
                return Err("declare the package's Loader pool in hirsel.hcfg".into());
            }
            return Ok(());
        };
        let mut configured = grants.clone();
        configured.foreign.clear();
        configured.exec.clear();
        if !configured.is_empty() {
            return Err(
                "this package declares program grants in hirsel.hcfg. Set dirs and grants there"
                    .into(),
            );
        }
        let mut manifest = program.grants;
        manifest.foreign.append(&mut grants.foreign);
        manifest.exec.append(&mut grants.exec);
        *grants = manifest;
        Ok(())
    }

    pub fn needs_std(&self) -> io::Result<bool> {
        let packages = std::iter::once(&self.package).chain(&self.dependencies);
        if packages
            .clone()
            .any(|package| package.dependencies.contains(&PackageId::v1("std")))
        {
            return Ok(true);
        }
        // Both typed places calls link the standard value codec, even for a
        // core-only caller. Loading those modules adds no source namespace edge.
        for source in packages
            .flat_map(|p| &p.sources)
            .filter(|s| s.foreign.is_none())
        {
            let bytes = source.read()?;
            if [b"hub_call".as_slice(), b"child_call"]
                .into_iter()
                .any(|call| bytes.windows(call.len()).any(|name| name == call))
            {
                return Ok(true);
            }
        }
        Ok(false)
    }
}

/// The resolved graph needed to open one package and its dependencies.
pub struct ResolvedDirectory<'a> {
    pub workspace: &'a crate::package_workspace::Workspace,
    pub libraries: &'a crate::package_store::Libraries,
    pub toolchain: &'a std::collections::BTreeSet<Id>,
    pub published: &'a BTreeMap<Id, Root>,
}

impl ResolvedDirectory<'_> {
    pub fn package_dir(
        &self,
        selected: &Id,
        include_tests: bool,
        installed: impl Fn() -> io::Result<Option<crate::installed::InstalledPackages>>,
    ) -> io::Result<PackageDir> {
        self.package_dir_cached(selected, include_tests, installed, None)
    }

    pub fn package_dir_cached(
        &self,
        selected: &Id,
        include_tests: bool,
        installed: impl Fn() -> io::Result<Option<crate::installed::InstalledPackages>>,
        mut cache: Option<&mut crate::installed::PackageCache>,
    ) -> io::Result<PackageDir> {
        use std::collections::BTreeSet;

        let selected_member = self.workspace.members.get(selected);
        let selected_test_bindings = include_tests
            .then(|| self.workspace.test_bindings.get(selected))
            .flatten();
        let mut ceilings = BTreeMap::<&Id, Vec<(PackageId, String, u32)>>::new();
        for (consumer, member) in &self.workspace.members {
            for (alias, ceiling) in &member.ceilings {
                ceilings.entry(&member.aliases[alias]).or_default().push((
                    consumer.compiler_id(),
                    format!("{}: dependencies.{alias}", member.manifest_path.display()),
                    *ceiling,
                ));
            }
        }
        if let (Some(member), Some(tests)) = (selected_member, selected_test_bindings) {
            for (alias, ceiling) in &tests.ceilings {
                ceilings.entry(&tests.aliases[alias]).or_default().push((
                    selected.compiler_id(),
                    format!(
                        "{}: tests.dependencies.{alias}",
                        member.manifest_path.display()
                    ),
                    *ceiling,
                ));
            }
        }
        let mut seen = BTreeSet::new();
        let mut pending = vec![selected.clone()];
        let mut dependencies = Vec::new();
        let mut main = None;
        while let Some(id) = pending.pop() {
            if id.name == "std" || !seen.insert(id.clone()) {
                continue;
            }
            let root = self.published.get(&id).copied();
            let toolchain_package;
            let mut supplied = false;
            let (content, bindings) = if let Some(member) = self.workspace.members.get(&id) {
                supplied = member.toolchain;
                let bindings = self
                    .workspace
                    .linked_aliases(member, include_tests && &id == selected)
                    .map(|(alias, id)| (alias.as_str(), id))
                    .collect::<Vec<_>>();
                (&member.content, bindings)
            } else {
                let content = if self.toolchain.contains(&id) {
                    toolchain_package = crate::installed::InstalledPackages::read_cached(
                        &id,
                        &installed,
                        cache.as_deref_mut(),
                    )?;
                    supplied = true;
                    &toolchain_package
                } else {
                    &self.libraries[&root.unwrap()].content
                };
                (content, content_bindings(content))
            };
            pending.extend(bindings.iter().map(|(_, id)| (**id).clone()));
            let tests = if include_tests && &id == selected {
                selected_member.map(|member| &member.tests)
            } else {
                None
            };
            let mut package =
                PackageDir::manifest_from_content(content, Some(selected), root, bindings, tests);
            package.toolchain = supplied;
            if let Some(member) = self.workspace.members.get(&id) {
                let directory = self.workspace.directory.join(&member.directory);
                for source in &mut package.sources {
                    let capture = source.captured.as_mut().unwrap();
                    source.file = directory.join(source.package_path.as_ref().unwrap());
                    capture.on_disk = true;
                }
            }
            if let Some(rows) = ceilings.remove(&id) {
                package.namespace.as_mut().unwrap().authority = rows;
            }
            if let Some(member) = self.workspace.members.get(&id) {
                // A member's own sources follow its own manifest; a published copy
                // carries no `stated_loops` (LANG-16).
                let namespace = package.namespace.as_mut().unwrap();
                namespace.stated_loops = member.package.stated_loops;
                namespace.test_aliases = member.package.test_dependencies.keys().cloned().collect();
            }
            if &id == selected {
                if let Some(member) = selected_member {
                    package.namespace.as_mut().unwrap().program_exports =
                        member.package.exports.clone();
                }
                main = Some(package);
            } else {
                dependencies.push(package);
            }
        }
        let tests = if include_tests {
            selected_member
                .and_then(|member| {
                    member
                        .package
                        .tests
                        .as_ref()
                        .map(|tests| TestRuns::from_config(tests, &member.manifest_path))
                })
                .transpose()?
        } else {
            None
        };
        let program = selected_member
            .and_then(|member| {
                let grants = member.package.program.as_ref()?.grants.as_ref()?;
                Some(
                    grants::decode(grants.iter().cloned())
                        .map_err(|e| {
                            io::Error::other(format!("{}: {e}", member.manifest_path.display()))
                        })
                        .map(|grants| ProgramGrants { grants }),
                )
            })
            .transpose()?;
        Ok(PackageDir {
            package: main.expect("the selection is a non-toolchain package"),
            dependencies,
            entry: selected_member.map_or_else(
                || PackageDir::archive_entry(selected),
                |member| member.package.entry.clone(),
            ),
            manifest: Some(selected_member.map_or_else(
                || self.workspace.directory.clone(),
                |member| member.manifest_path.parent().unwrap().to_owned(),
            )),
            tests,
            refusal_cases: selected_member
                .filter(|_| include_tests)
                .map(|member| member.refusal_cases.clone())
                .unwrap_or_default(),
            program,
            launch: selected_member
                .map(|member| member.package.launch.clone())
                .unwrap_or_default(),
        })
    }
}

#[cfg(test)]
mod tests;
