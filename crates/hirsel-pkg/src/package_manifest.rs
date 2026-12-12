use crate::package_content::{Id, PathTree, Root, symbol_prefix, target_name};
use crate::package_dir::{module_path, path_rule};
use hirsel_config_schema::{Config, pkg_v1 as cfg};
use hirsel_core_ids::Sha256Digest;
mod git;
pub mod name;
use git::git_ref_rule;
pub use git::{GitSource, git_dir_rule, git_rev_rule, git_url_rule};
use hirsel_core_ids::DefPath;
use hirsel_core_ids::hirsel_version::{Core, HirselVersion};
use name::{self as names, Version, dashed_package_name, package_name_refusal};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum SourceLocation {
    Archive(String),
    Url(String),
    Registry(crate::origin::Origin),
    Git(GitSource),
}

impl std::fmt::Display for SourceLocation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Archive(path) => write!(f, "archive:{path}"),
            Self::Url(url) => write!(f, "url:{url}"),
            Self::Registry(origin) => write!(f, "registry:{origin}"),
            Self::Git(git) => {
                write!(f, "{}", git.commit())?;
                match &git.dir {
                    Some(dir) => write!(f, "/{dir}"),
                    None => Ok(()),
                }
            }
        }
    }
}

#[derive(Clone)]
pub enum Dependency {
    Toolchain(Id),
    Member(Id, String, u32),
    Published(Id, Root, Option<SourceLocation>, u32),
    Inherited,
}

#[derive(Clone)]
pub struct Archive {
    pub file: String,
    pub pin: Sha256Digest,
    /// Declared system libraries in ascending order bytewise (FFI-2).
    pub system: Vec<String>,
}

/// A foreign module's pinned code: archives per target, or one contained
/// WebAssembly module for every target (FFI-10).
#[derive(Clone)]
pub enum Code {
    Native {
        thread: hirsel_core_ids::ForeignThread,
        archives: BTreeMap<String, Archive>,
    },
    Wasm(Archive),
}

#[derive(Clone)]
pub struct Foreign {
    pub symbols: String,
    pub code: Code,
}

#[derive(Clone)]
pub struct Package {
    pub id: Id,
    pub version: Version,
    /// The minimum Hirsel (MIN-1); `None` only for a toolchain package.
    pub min_hirsel: Option<Core>,
    /// The one-line summary a registry release of this package carries.
    pub description: Option<String>,
    /// Registry discovery slugs, outside canonical library content.
    pub topics: Option<Vec<String>>,
    /// LANG-16: every `loop` and `while` in this package's own sources states
    /// `limit` or `forever`. Outside canonical library content.
    pub stated_loops: bool,
    pub comptime: hirsel_core_ids::ComptimeEnvelope,
    pub inherit_charge: bool,
    pub assets: Vec<String>,
    pub sources: BTreeMap<String, Vec<String>>,
    pub test_sources: BTreeMap<String, Vec<String>>,
    /// PROG-4: the package's refusal case files, each outside its modules.
    pub refusal_cases: Vec<String>,
    pub dependencies: BTreeMap<String, Dependency>,
    pub test_dependencies: BTreeMap<String, Dependency>,
    pub entry: DefPath,
    pub compute_exports: Vec<DefPath>,
    /// The type whose value a compute artifact keeps between calls.
    pub compute_state: Option<DefPath>,
    pub guest_archives: BTreeMap<String, String>,
    pub exports: BTreeMap<String, hirsel_core_resolve::ProgramExport>,
    pub tests: Option<cfg::Tests>,
    /// `[program]`'s run configuration, when it declares any of its keys.
    pub program: Option<cfg::Program>,
    pub launch: ManifestLaunch,
    pub foreign: BTreeMap<Vec<String>, Foreign>,
    /// Registered document roots (`alias.Type`) and the public witness
    /// function of this package each one names (HCFG-VALIDATE-1 tooling).
    pub schemas: BTreeMap<String, DefPath>,
}

impl Package {
    /// How the package source `file` (relative to the manifest, `/`-separated)
    /// parses: a foreign module's file holds bodiless `pub fn` headers (FFI-2),
    /// every other file is ordinary source.
    pub fn source_mode(&self, file: &str) -> hirsel_core_syntax::ParseMode {
        match self.sources.get(file) {
            Some(module) if self.foreign.contains_key(module) => {
                hirsel_core_syntax::ParseMode::Foreign
            }
            _ => hirsel_core_syntax::ParseMode::Source,
        }
    }
}

pub struct Workspace {
    pub dev: Option<Vec<(String, cfg::DevPlace)>>,
    /// Dev edge name to its routes, each a path prefix and the dev member it reaches.
    pub dev_edges: Vec<(String, Vec<(String, String)>)>,
    pub members: Vec<String>,
    pub charge: Option<String>,
    pub dependencies: BTreeMap<String, Dependency>,
}

pub type Selections = BTreeMap<Id, (Root, Option<SourceLocation>)>;

pub struct Manifest {
    pub toolchain: Option<cfg::ToolchainPin>,
    pub selections: Option<Selections>,
    pub package: Option<Package>,
    pub workspace: Option<Workspace>,
}

/// Settings declared by the selected package, outside its content identity.
mod launch;
pub use launch::ManifestLaunch;

/// Decode a package manifest, a `pkg_v1.Package` or `pkg_v1.Workspace` root,
/// with its validation rules; `is_workspace` reports which root it is. Every
/// manifest read goes through here, so this installs the rules' engine.
pub fn package_document(
    bytes: &[u8],
    is_workspace: &mut bool,
) -> Result<hirsel_config_schema::Document<'static>, hirsel_config_schema::Report> {
    hirsel_core_eval::validate::install();
    hirsel_data::decode_with_root(
        bytes,
        &[cfg::Package::schema(), cfg::Workspace::schema()],
        hirsel_config_schema::Limits {
            diagnostics: hirsel_config_schema::Limits::default().collection,
            ..hirsel_config_schema::Limits::default()
        },
        &mut |s| *is_workspace = s.root() == "Workspace",
    )
}

impl Manifest {
    pub fn parse(bytes: &[u8], path: &Path) -> Result<Self, String> {
        Self::classify(bytes, path).1
    }

    pub fn parse_tolerant(bytes: &[u8], path: &Path) -> Result<Self, String> {
        Self::classify_tolerant(bytes, path).1
    }

    pub fn classify(bytes: &[u8], path: &Path) -> (bool, Result<Self, String>) {
        match crate::installed::running_version() {
            Ok(running) => Self::classify_with(bytes, path, running, false),
            Err(error) => (false, Err(format!("{}: {error}", path.display()))),
        }
    }

    pub fn classify_tolerant(bytes: &[u8], path: &Path) -> (bool, Result<Self, String>) {
        match crate::installed::running_version() {
            Ok(running) => Self::classify_with(bytes, path, running, true),
            Err(error) => (false, Err(format!("{}: {error}", path.display()))),
        }
    }

    /// `classify` as the toolchain `running` reads it. MIN-3: a well-formed
    /// minimum that `running` does not satisfy refuses before the schema applies,
    /// whatever else the manifest holds.
    pub(crate) fn classify_as(
        bytes: &[u8],
        path: &Path,
        running: &HirselVersion,
    ) -> (bool, Result<Self, String>) {
        Self::classify_with(bytes, path, running, false)
    }

    pub(crate) fn minimum_refusal(
        bytes: &[u8],
        path: &Path,
        running: &HirselVersion,
    ) -> Option<(bool, String)> {
        let (workspace, [minimum, name, version]) =
            hirsel_config_schema::pre_read_min_hirsel(bytes)?;
        let minimum = Core::parse(minimum.as_deref()?)?;
        if running.satisfies(minimum) {
            return None;
        }
        let id = match (name, version.as_deref().and_then(Version::parse)) {
            (Some(name), Some(version)) => format!("{name}@{}", version.major),
            (Some(name), None) => name,
            (None, _) => "this package".into(),
        };
        Some((
            workspace,
            format!(
                "{}: min_hirsel: {id} requires Hirsel {minimum} or later; this is Hirsel {running}\n  {}",
                path.display(),
                hirsel_core_ids::hirsel_version::minimum_remedy(),
            ),
        ))
    }

    fn classify_with(
        bytes: &[u8],
        path: &Path,
        running: &HirselVersion,
        tolerant: bool,
    ) -> (bool, Result<Self, String>) {
        if let Some((workspace, refusal)) = Self::minimum_refusal(bytes, path, running) {
            return (workspace, Err(refusal));
        }
        let mut workspace = false;
        let document = match package_document(bytes, &mut workspace) {
            Ok(document) => document,
            Err(report) => return (workspace, Err(report.render(Some(path), bytes))),
        };
        let result = (|| {
            if workspace {
                let root = cfg::Workspace::from_value(&document.value).expect("workspace schema");
                if root
                    .root_package
                    .as_ref()
                    .is_some_and(|p| p.toolchain.is_some())
                {
                    return Err("root_package.toolchain: declare toolchain on the workspace".into());
                }
                if root
                    .root_package
                    .as_ref()
                    .is_some_and(|p| p.selections.is_some())
                {
                    return Err(
                        "root_package.selections: declare selections on the workspace".into(),
                    );
                }
                let mut dirs = BTreeSet::new();
                for member in &root.members {
                    path_rule(member, "").map_err(|e| {
                        format!("workspace.members: {member:?} breaks the path rules: {e}")
                    })?;
                    if !dirs.insert(member) {
                        return Err(format!("workspace.members: {member:?} is listed twice"));
                    }
                }
                let dev_edges = root.dev_edges.unwrap_or_default();
                if !dev_edges.is_empty() && root.dev.is_none() {
                    return Err("workspace.dev_edges: requires workspace.dev".into());
                }
                for (edge, routes) in &dev_edges {
                    // Edges share the Peer and Origin namespace with dev members.
                    if edge.is_empty() || edge == "." || dirs.contains(edge) {
                        return Err(format!(
                            "workspace.dev_edges: {edge:?} is a member name or empty"
                        ));
                    }
                    if routes.is_empty() {
                        return Err(format!("workspace.dev_edges: {edge:?} has no routes"));
                    }
                    for (prefix, _) in routes {
                        edge_prefix(prefix).map_err(|e| {
                            format!("workspace.dev_edges: {edge:?} prefix {prefix:?} {e}")
                        })?;
                    }
                }
                let charge = match root.charge {
                    Some(cfg::Charge::WorkspaceCharge) => {
                        return Err("a workspace cannot inherit its own charge policy".into());
                    }
                    Some(cfg::Charge::ChargeV1) => Some("charge-v1".into()),
                    None => None,
                };
                Ok(Self {
                    toolchain: root.toolchain,
                    workspace: Some(Workspace {
                        dev: root.dev,
                        dev_edges,
                        members: root.members,
                        charge,
                        dependencies: dependencies(
                            root.dependencies.unwrap_or_default(),
                            "workspace.dependencies",
                            false,
                            tolerant,
                        )?,
                    }),
                    selections: root.selections.map(selections).transpose()?,
                    package: root
                        .root_package
                        .map(|pkg| Self::package(pkg, tolerant))
                        .transpose()?,
                })
            } else {
                let mut pkg = cfg::Package::from_value(&document.value).expect("package schema");
                Ok(Self {
                    toolchain: pkg.toolchain.take(),
                    selections: pkg.selections.take().map(selections).transpose()?,
                    package: Some(Self::package(pkg, tolerant)?),
                    workspace: None,
                })
            }
        })();
        (
            workspace,
            result.map_err(|e| format!("{}: {e}", path.display())),
        )
    }

    fn package(mut package: cfg::Package, tolerant: bool) -> Result<Package, String> {
        let comptime = package.comptime_envelope();
        // The toolchain owns std@1's source inventory and binds it only to core@1.
        if package.name == "std" {
            return Err(
                "package.name: std@1 is reserved for the toolchain and binds no published package"
                    .into(),
            );
        }
        // A bare name is a toolchain package's, in the toolchain's own manifests (section 2).
        let toolchain = crate::package_content::toolchain_major(&package.name).is_some();
        if !(names::scoped(&package.name) || names::local(&package.name) || toolchain) {
            return Err(package_name_refusal(
                "package.name",
                &package.name,
                "a scoped or local name",
                |name| names::scoped(name) || names::local(name),
            ));
        }
        let version = Version::parse(&package.version).ok_or_else(|| {
            format!(
                "package.version: {:?} is not MAJOR.MINOR.PATCH[-PRE]",
                package.version
            )
        })?;
        let declared = Some(package.min_hirsel.as_str()).filter(|text| !text.is_empty());
        let min_hirsel = min_hirsel(declared, toolchain)?;
        let id = Id {
            name: package.name,
            major: version.major,
        };
        let inherit_charge = package.charge == cfg::Charge::WorkspaceCharge;
        let dependencies = dependencies(package.dependencies, "dependencies", true, tolerant)?;
        let mut launch = ManifestLaunch::read(
            package.deploy,
            package.build,
            package.place,
            package.compute,
        )?;
        let program = package.program;
        if let Some(sizing) = program.as_ref().and_then(|p| p.sizing.as_deref()) {
            let parts = module_path(sizing)
                .filter(|parts| parts.len() >= 2)
                .ok_or_else(|| {
                    format!(
                        "program.sizing: {sizing:?} must name a package-local module and function"
                    )
                })?;
            launch.sizing = DefPath::from_full(&format!("{id}/{}", parts.join("/")));
        }
        let module = program
            .as_ref()
            .and_then(|p| p.module.as_deref())
            .unwrap_or("main");
        let function = program
            .as_ref()
            .and_then(|p| p.function.as_deref())
            .unwrap_or("main");
        let modules = module_path(module)
            .ok_or_else(|| format!("program.module: {module:?} is not a module path"))?;
        if module_path(function).is_none_or(|parts| parts.len() != 1) {
            return Err(format!(
                "program.function: {function:?} is not an identifier"
            ));
        }
        let entry = DefPath::from_full(&format!("{id}/{}/{function}", modules.join("/"))).unwrap();
        let compute_exports = package
            .compute_exports
            .unwrap_or_default()
            .into_iter()
            .map(|entry| {
                let parts = module_path(&entry).filter(|parts| parts.len() >= 2).ok_or_else(|| {
                    format!("compute_exports: {entry:?} must name a package-local module and function")
                })?;
                Ok(DefPath::from_full(&format!("{id}/{}", parts.join("/"))).unwrap())
            })
            .collect::<Result<_, String>>()?;
        let compute_state = package
            .compute_state
            .map(|state| {
                let parts = module_path(&state)
                    .filter(|parts| parts.len() >= 2)
                    .ok_or_else(|| {
                        format!(
                            "compute_state: {state:?} must name a package-local module and type"
                        )
                    })?;
                Ok::<_, String>(DefPath::from_full(&format!("{id}/{}", parts.join("/"))).unwrap())
            })
            .transpose()?;
        let exports = program
            .iter()
            .flat_map(|program| program.exports.iter().flatten())
            .map(|(name, export)| {
                let field = format!("program.exports.{name}");
                if name.is_empty() || name == "main" {
                    return Err(format!("{field}: invalid export name {name:?}"));
                }
                let module = export.module.as_deref().unwrap_or("main");
                let modules = module_path(module)
                    .ok_or_else(|| format!("{field}.module: {module:?} is not a module path"))?;
                let function = &export.function;
                if module_path(function).is_none_or(|parts| parts.len() != 1) {
                    return Err(format!(
                        "{field}.function: {function:?} is not an identifier"
                    ));
                }
                let path =
                    DefPath::from_full(&format!("{id}/{}/{function}", modules.join("/"))).unwrap();
                let role = match export.role {
                    cfg::Role::Replay => hirsel_core_resolve::ProgramExportRole::Replay,
                    cfg::Role::Publish => hirsel_core_resolve::ProgramExportRole::Publish,
                };
                Ok((
                    name.clone(),
                    hirsel_core_resolve::ProgramExport { path, role },
                ))
            })
            .collect::<Result<BTreeMap<_, _>, String>>()?;
        if package.sources.is_empty() {
            return Err("sources: a package lists at least one source".into());
        }
        let sources = source_paths(package.sources, "sources")?;
        let mut tests = package.tests.take();
        let test_dependencies = crate::package_manifest::dependencies(
            tests
                .as_mut()
                .and_then(|tests| tests.dependencies.take())
                .unwrap_or_default(),
            "tests.dependencies",
            true,
            // Only test resolution requires an installed toolchain dependency.
            true,
        )?;
        if let Some(alias) = test_dependencies
            .keys()
            .find(|alias| dependencies.contains_key(*alias))
        {
            return Err(format!(
                "tests.dependencies.{alias}: alias already declared in dependencies"
            ));
        }
        let test_sources = tests
            .as_mut()
            .map(|t| source_paths(std::mem::take(&mut t.sources), "tests.sources"))
            .transpose()?
            .unwrap_or_default();
        // PROG-4: each refusal case is one file, outside the package's modules.
        let refusal_cases = tests
            .as_mut()
            .and_then(|t| t.refusals.take())
            .unwrap_or_default();
        for path in &refusal_cases {
            path_rule(path, ".hirsel").map_err(|rule| {
                format!("tests.refusals: {path:?} breaks the path rules: {rule}")
            })?;
        }
        let mut prefixes = BTreeSet::new();
        let mut archive_paths = BTreeSet::new();
        let mut foreign = BTreeMap::new();
        let mut listed = Vec::new();
        listed.extend(sources.keys().map(|p| (p.as_str(), "sources".to_owned())));
        listed.extend(
            test_sources
                .keys()
                .map(|p| (p.as_str(), "tests.sources".to_owned())),
        );
        listed.extend(
            refusal_cases
                .iter()
                .map(|p| (p.as_str(), "tests.refusals".to_owned())),
        );
        let mut schemas = BTreeMap::new();
        for (root, binding) in package.schemas.unwrap_or_default() {
            let parts = module_path(&root);
            let Some([alias, _]) = parts.as_deref() else {
                return Err(format!(
                    "schemas: {root:?} is not a qualified document root `alias.Type`"
                ));
            };
            // A document header never shadows a built-in schema.
            if hirsel_config_schema::catalog()
                .iter()
                .any(|schema| schema.module() == alias.as_str())
            {
                return Err(format!(
                    "schemas.{root}: {alias} is a built-in schema module"
                ));
            }
            let parts = module_path(&binding)
                .filter(|parts| parts.len() >= 2)
                .ok_or_else(|| {
                    format!("schemas.{root}: {binding:?} must name a module and function")
                })?;
            let module = &parts[..parts.len() - 1];
            if !sources.values().any(|path| path.as_slice() == module) {
                return Err(format!(
                    "schemas.{root}: module {} is not a source module of this package",
                    module.join(".")
                ));
            }
            // The reader refuses a duplicate map key, so each root is new.
            schemas.insert(
                root,
                DefPath::from_full(&format!("{id}/{}", parts.join("/"))).unwrap(),
            );
        }
        let mut guest_archives = BTreeMap::new();
        for (module, alias) in package.guest_archives.unwrap_or_default() {
            if !names::identifier(&module)
                || module_path(&module).is_none_or(|path| path.len() != 1)
                || !dependencies.contains_key(&alias)
            {
                return Err(format!(
                    "guest_archives: expected a module identifier and a declared dependency, found {module:?}, {alias:?}"
                ));
            }
            if sources
                .values()
                .chain(test_sources.values())
                .any(|path| path.first() == Some(&module))
                || guest_archives.insert(module.clone(), alias).is_some()
            {
                return Err(format!(
                    "guest_archives: module {module:?} is already declared"
                ));
            }
        }
        let guest_paths: Vec<_> = guest_archives
            .keys()
            .map(|module| format!("{module}.hirsel"))
            .collect();
        listed.extend(
            guest_paths
                .iter()
                .map(|path| (path.as_str(), "guest_archives".to_owned())),
        );
        let foreign_modules: BTreeMap<_, _> =
            package.foreign.unwrap_or_default().into_iter().collect();
        for (name, module) in &foreign_modules {
            let field = format!("foreign.{name}");
            let symbols = match module {
                cfg::ForeignModule::Native { symbols, .. }
                | cfg::ForeignModule::Contained { symbols, .. } => symbols,
            };
            let components = module_path(name)
                .ok_or_else(|| format!("{field}: {name:?} is not a module path"))?;
            let count = sources.values().filter(|path| **path == components).count();
            if count != 1 {
                return Err(format!("{field}: module {name} is formed by {count} files"));
            }
            if test_sources.values().any(|path| *path == components) {
                return Err(format!("{field}: a test-only file joins module {name}"));
            }
            if !symbol_prefix(symbols) || !prefixes.insert(symbols) {
                return Err(format!("{field}.symbols: bad symbol prefix {:?}", symbols));
            }
            let code = match module {
                cfg::ForeignModule::Contained { file, sha256, .. } => {
                    path_rule(file, ".wasm").map_err(|rule| {
                        format!("{field}: {:?} breaks the path rules: {rule}", file)
                    })?;
                    if !archive_paths.insert(file) {
                        return Err(format!("{field}: {:?} is named by two rows", file));
                    }
                    listed.push((file, field.clone()));
                    let pin = Sha256Digest::parse(sha256).ok_or_else(|| {
                        format!("{field}.module: sha256 must be 64 lower-case hex digits")
                    })?;
                    Code::Wasm(Archive {
                        file: file.clone(),
                        pin,
                        system: Vec::new(),
                    })
                }
                cfg::ForeignModule::Native {
                    thread, archives, ..
                } => {
                    let thread = match thread {
                        None | Some(cfg::Thread::Any) => hirsel_core_ids::ForeignThread::Any,
                        Some(cfg::Thread::Own) => hirsel_core_ids::ForeignThread::Own,
                        Some(cfg::Thread::Initial) => hirsel_core_ids::ForeignThread::Initial,
                    };
                    let mut rows = BTreeMap::new();
                    for row in archives {
                        if !target_name(&row.target) {
                            return Err(format!("{field}.archives: bad target {:?}", row.target));
                        }
                        path_rule(&row.file, ".a").map_err(|rule| {
                            format!("{field}: {:?} breaks the path rules: {rule}", row.file)
                        })?;
                        if !archive_paths.insert(&row.file) {
                            return Err(format!(
                                "{field}: {:?} is named by two archive rows",
                                row.file
                            ));
                        }
                        listed.push((&row.file, field.clone()));
                        let pin = Sha256Digest::parse(&row.sha256).ok_or_else(|| {
                            format!("{field}.archives: sha256 must be 64 lower-case hex digits")
                        })?;
                        let mut system = BTreeSet::new();
                        for library in row.system.iter().flatten() {
                            crate::system_libraries::admit(
                                &row.target,
                                library,
                                min_hirsel,
                                &field,
                            )?;
                            if !system.insert(library.clone()) {
                                return Err(format!(
                                    "{field}: system library {library:?} is declared twice for {}",
                                    row.target
                                ));
                            }
                        }
                        let archive = Archive {
                            file: row.file.clone(),
                            pin,
                            system: system.into_iter().collect(),
                        };
                        if rows.insert(row.target.clone(), archive).is_some() {
                            return Err(format!("{field}.archives: two rows for {}", row.target));
                        }
                    }
                    Code::Native {
                        thread,
                        archives: rows,
                    }
                }
            };
            foreign.insert(
                components,
                Foreign {
                    symbols: symbols.clone(),
                    code,
                },
            );
        }
        let assets = package.assets.unwrap_or_default();
        crate::package_content::asset_count(assets.len())?;
        for path in &assets {
            let suffix =
                crate::package_content::asset_path(path, min_hirsel.unwrap_or(Core::LOCAL))?;
            path_rule(path, suffix).map_err(|error| format!("bad path {path:?}: {error}"))?;
            listed.push((path, "assets".to_owned()));
        }
        listed.sort_by_cached_key(|(path, _)| (path.to_ascii_lowercase(), *path));
        let mut tree = PathTree::default();
        for (path, field) in listed {
            tree.insert(path)
                .map_err(|error| format!("{field}: {error}"))?;
        }
        Ok(Package {
            id,
            version,
            min_hirsel,
            description: package.description,
            topics: package.topics,
            comptime,
            stated_loops: package.stated_loops.unwrap_or(false),
            inherit_charge,
            sources,
            assets,
            test_sources,
            refusal_cases,
            dependencies,
            test_dependencies,
            entry,
            compute_exports,
            compute_state,
            guest_archives,
            tests,
            program: program.filter(|p| p.grants.is_some()),
            launch,
            exports,
            foreign,
            schemas,
        })
    }
}

/// MIN-1: a scoped or local package declares a minimum at or above the base; a
/// toolchain package declares none.
fn min_hirsel(declared: Option<&str>, toolchain: bool) -> Result<Option<Core>, String> {
    let base = Core::minimum_base();
    match (declared, toolchain) {
        (None, true) => Ok(None),
        (Some(_), true) => Err("min_hirsel: a toolchain package declares no minimum".into()),
        (None, false) => {
            let example = crate::installed::running_version()
                .map_or(base, HirselVersion::new_package_minimum);
            Err(format!(
                "min_hirsel: a package declares its minimum Hirsel, for example min_hirsel: \"{example}\""
            ))
        }
        (Some(text), false) => match Core::parse(text) {
            None => Err(format!("min_hirsel: {text:?} is not MAJOR.MINOR.PATCH")),
            Some(core) if core < base => Err(format!(
                "min_hirsel: {text:?} is below {base}, the first Hirsel that reads min_hirsel"
            )),
            Some(core) => Ok(Some(core)),
        },
    }
}

fn source_paths(
    sources: Vec<(String, String)>,
    field: &str,
) -> Result<BTreeMap<String, Vec<String>>, String> {
    sources
        .into_iter()
        .map(|(path, module)| {
            path_rule(&path, ".hirsel")
                .map_err(|rule| format!("{field}: {path:?} breaks the path rules: {rule}"))?;
            let parts = module_path(&module)
                .ok_or_else(|| format!("{field}: {module:?} is not a module path"))?;
            Ok((path, parts))
        })
        .collect()
}

fn selected_identity(key: &str) -> Option<Id> {
    let (name, major) = key.split_once('@')?;
    let id = Id {
        name: name.into(),
        major: major.parse().ok()?,
    };
    (names::scoped(name) && id.to_string() == key).then_some(id)
}

pub fn selections(rows: Vec<(String, cfg::Selection)>) -> Result<Selections, String> {
    rows.into_iter()
        .map(|(key, selection)| {
            let id = selected_identity(&key).ok_or_else(|| {
                let mut error = format!("selections: {key:?} is not a scoped identity");
                if let Some((name, major)) = key.split_once('@')
                    && let Some(fixed) = names::underscore_spelling(name, names::scoped)
                    && let Some(id) = selected_identity(&format!("{fixed}@{major}"))
                {
                    error.push_str("; ");
                    error.push_str(&dashed_package_name(&id.to_string()));
                }
                error
            })?;
            let (root, mut source) = published(&selection.root, selection.locator, "selections")?;
            if let Some(SourceLocation::Archive(path)) = &mut source {
                *path = crate::package_workspace::archive_path(Path::new(""), path).ok_or_else(
                    || format!("selections: archive {path:?} is not inside the workspace root"),
                )?;
            }
            Ok((id, (root, source)))
        })
        .collect()
}

fn published(
    pin: &str,
    locator: cfg::Locator,
    field: &str,
) -> Result<(Root, Option<SourceLocation>), String> {
    let root = Root::parse(pin)
        .ok_or_else(|| format!("{field}.root: expected sha256: and 64 lower-case hex digits"))?;
    let source = match locator {
        cfg::Locator::Store => None,
        cfg::Locator::Archive(path) => Some(SourceLocation::Archive(path)),
        cfg::Locator::Url(url) => {
            if !url.starts_with("https://") {
                return Err(format!("{field}.url: expected an HTTPS URL"));
            }
            Some(SourceLocation::Url(url))
        }
        cfg::Locator::Registry(url) => Some(SourceLocation::Registry(
            crate::origin::Origin::parse(&url).map_err(|e| format!("{field}.registry: {e}"))?,
        )),
        cfg::Locator::Git {
            url,
            rev,
            reference,
            dir,
        } => {
            git_url_rule(&url).map_err(|e| format!("{field}.git: {e}"))?;
            if !git_rev_rule(&rev) {
                return Err(format!(
                    "{field}.rev: {rev:?} is not a full commit id of 40 or 64 lower-case hex digits"
                ));
            }
            if reference.is_some() && url.starts_with("file://") {
                return Err(format!(
                    "{field}.ref: a file:// source names its commit, never a reference"
                ));
            }
            if let Some(reference) = &reference
                && !git_ref_rule(reference)
            {
                return Err(format!(
                    "{field}.ref: {reference:?} is not refs/heads/<name> or refs/tags/<name>"
                ));
            }
            if let Some(dir) = &dir {
                git_dir_rule(dir)
                    .map_err(|e| format!("{field}.dir: {dir:?} breaks the path rules: {e}"))?;
            }
            Some(SourceLocation::Git(GitSource {
                url,
                rev,
                reference,
                dir,
            }))
        }
    };
    Ok((root, source))
}

/// The ceiling mask of comma-separated kind names (`--allow K1,K2`). A name must be a
/// case of `pkg_v1.Capability`, the enum a manifest's `authority` list takes, so the two
/// spellings accept the same kinds.
pub fn capability_mask(names: &str) -> Result<u32, String> {
    let types = <cfg::Package as Config>::schema().types();
    let Some(hirsel_data::Body::Sum(cases)) = types
        .iter()
        .find(|nominal| nominal.name == "Capability")
        .map(|nominal| &nominal.body)
    else {
        unreachable!("pkg_v1 declares Capability as a sum")
    };
    let mut mask = 0;
    for name in names.split(',') {
        let bit = cases
            .iter()
            .any(|case| case.name == name)
            .then(|| crate::grant::kind(name))
            .flatten()
            .map(|kind| 1u32 << kind)
            .ok_or_else(|| format!("{name:?} is not a capability kind"))?;
        if mask & bit != 0 {
            return Err(format!("names {name} twice"));
        }
        mask |= bit;
    }
    Ok(mask)
}

fn ceiling(kinds: &[cfg::Capability], field: &str) -> Result<u32, String> {
    use cfg::Capability as C;
    use hirsel_core_ids::launch::GrantKind as G;
    let mut mask = 0;
    for kind in kinds {
        let tag = match kind {
            C::Dir => G::Dir,
            C::Net => G::Net,
            C::Clock => G::Clock,
            C::Random => G::Random,
            C::Stdout => G::Stdout,
            C::Stderr => G::Stderr,
            C::Stdin => G::Stdin,
            C::Env => G::Env,
            C::Process => G::Process,
            C::Tasks => G::Tasks,
            C::Args => G::Args,
            C::Secret => G::Secret,
            C::Foreign => G::Foreign,
            C::Exec => G::Exec,
            C::Cred => G::Cred,
            C::Loader => G::Loader,
            C::Compiler => G::Compiler,
            C::Hub => G::Hub,
            C::ChildCall => G::ChildCall,
            C::Places => G::Places,
            C::Seed => G::Seed,
            C::Cores => G::Cores,
            C::Handover => G::Handover,
            C::Telemetry => G::Telemetry,
        };
        let bit = 1u32 << tag as u8;
        if mask & bit != 0 {
            return Err(format!("{field}.authority: names {kind:?} twice"));
        }
        mask |= bit;
    }
    Ok(mask)
}

/// A dev edge route prefix: an absolute request path of nonempty segments,
/// compared byte for byte with the request's undecoded path.
fn edge_prefix(prefix: &str) -> Result<(), &'static str> {
    if !prefix.starts_with('/') {
        return Err("must start with /");
    }
    if prefix != "/" && (prefix.ends_with('/') || prefix.contains("//")) {
        return Err("must not end with / or contain an empty segment");
    }
    if !prefix
        .bytes()
        .all(|b| b.is_ascii_graphic() && b != b'?' && b != b'#')
    {
        return Err("must be visible ASCII without ? or #");
    }
    Ok(())
}

/// Direct package aliases before workspace inheritance.
pub fn direct_dependencies(
    rows: Vec<(String, cfg::Dependency)>,
) -> Result<BTreeMap<String, Dependency>, String> {
    dependencies(rows, "dependencies", true, false)
}

fn dependencies(
    rows: Vec<(String, cfg::Dependency)>,
    container: &str,
    allow_inherited: bool,
    tolerant: bool,
) -> Result<BTreeMap<String, Dependency>, String> {
    rows.into_iter().map(|(alias, binding)| {
        let field = format!("{container}.{alias}");
        if alias == "core" { return Err(format!("{field}: core@1 is bound in every package and is not declared")); }
        if !names::alias(&alias) {
            let mut error = format!("{field}: {alias:?} is not an alias: [a-z][a-z0-9_]* with at most 64 bytes");
            if let Some(fixed) = names::underscore_spelling(&alias, names::alias) {
                error.push_str(&format!("; dependency aliases do not allow `-`; use `{fixed}`"));
            }
            return Err(error);
        }
        let dep = match binding {
            cfg::Dependency::Inherit if allow_inherited => Dependency::Inherited,
            cfg::Dependency::Inherit => return Err(format!("{field}: workspace dependencies cannot inherit")),
            cfg::Dependency::Toolchain {package, major, authority} => {
                if !authority.is_empty() { return Err(format!("{field}.authority: a toolchain binding takes no authority")); }
                if package != alias {
                    if let Some(fixed) = names::underscore_spelling(&package, |fixed| {
                        fixed == alias && (tolerant || crate::package_content::toolchain_major(fixed).is_some())
                    }) {
                        return Err(format!("{field}.package: {package:?} does not match its alias; {}", dashed_package_name(&fixed)));
                    }
                    return Err(format!("{field}: toolchain package {package} is bound only as {package}"));
                }
                match crate::package_content::toolchain_major(&alias) {
                    Some(supplied) if major != supplied => return Err(format!("{field}: the toolchain has {alias}@{supplied}, not {alias}@{major}")),
                    None if !tolerant => return Err(format!("{field}: {alias:?} is not a toolchain package")),
                    _ => Dependency::Toolchain(Id {name: package, major}),
                }
            }
            cfg::Dependency::Path {package, major, path, authority} => {
                if !names::any(&package) {
                    return Err(package_name_refusal(&format!("{field}.package"), &package, "a scoped or local name", |fixed| names::scoped(fixed) || names::local(fixed) || fixed == alias));
                }
                if names::identifier(&package) && package != alias { return Err(format!("{field}: {package} is a toolchain package's name, bound only as {package}")); }
                Dependency::Member(Id {name:package, major}, path, ceiling(&authority, &field)?)
            }
            cfg::Dependency::Published {package, major, root, locator, authority} => {
                if !names::scoped(&package) {
                    return Err(package_name_refusal(&format!("{field}.package"), &package, "a scoped name", names::scoped));
                }
                let (root,source) = published(&root, locator, &field)?;
                Dependency::Published(Id {name:package, major}, root, source, ceiling(&authority, &field)?)
            }
        };
        Ok((alias,dep))
    }).collect()
}

#[cfg(test)]
mod minimum_laws;

#[cfg(test)]
mod parse_error_tests;
