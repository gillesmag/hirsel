use hirsel_core_ids::{ForeignThread, PackageId, Sha256Digest};
use hirsel_core_syntax::{Derive, ParseMode, ParseOutput, Symbols, parse_bytes};
use std::path::{Path, PathBuf};

/// Tool input, not language syntax: one explicitly mapped module per source (PROG-1).
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct ModuleSource {
    pub file: PathBuf,
    /// A physical path relative to the package root, independent of the module and diagnostic name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub package_path: Option<String>,
    pub modules: Vec<String>,
    pub signatures: bool,
    /// A foreign interface module (FFI-1) and how its code runs.
    #[serde(default)]
    pub foreign: Option<Containment>,
    #[serde(skip)]
    pub captured: Option<CapturedSource>,
}

#[derive(Clone, Debug)]
pub struct CapturedSource {
    pub bytes: bytes::Bytes,
    pub name: Option<String>,
    /// Whether `ModuleSource::file` names a disk file rather than a synthetic label.
    pub on_disk: bool,
    pub test: bool,
}

impl ModuleSource {
    /// A disk file named by an explicit module without a package-relative path.
    pub fn disk(file: PathBuf, modules: Vec<String>, signatures: bool) -> Self {
        Self {
            file,
            modules,
            signatures,
            package_path: None,
            foreign: None,
            captured: None,
        }
    }

    pub fn mode(&self) -> ParseMode {
        if self.foreign.is_some() {
            ParseMode::Foreign
        } else if self.signatures {
            ParseMode::Signatures
        } else {
            ParseMode::Source
        }
    }

    pub fn disk_path(&self) -> Option<&Path> {
        self.captured
            .as_ref()
            .is_none_or(|source| source.on_disk)
            .then_some(self.file.as_path())
    }

    pub fn read(&self) -> std::io::Result<bytes::Bytes> {
        match &self.captured {
            Some(captured) => Ok(captured.bytes.clone()),
            None => std::fs::read(&self.file).map(bytes::Bytes::from),
        }
    }
    pub fn name(&self, manifest: Option<&Path>) -> std::io::Result<Option<String>> {
        if let Some(name) = self
            .captured
            .as_ref()
            .and_then(|capture| capture.name.as_ref())
        {
            return Ok(Some(name.clone()));
        }
        manifest
            .map(|root| crate::manifest_name(root, &self.file))
            .transpose()
    }
}
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct PackageManifest {
    pub package: PackageId,
    #[serde(default)]
    pub comptime: hirsel_core_ids::ComptimeEnvelope,
    pub sources: Vec<ModuleSource>,
    pub dependencies: Vec<PackageId>,
    #[serde(skip)]
    pub namespace: Option<PackageNamespace>,
    /// The installed toolchain supplied this package (its core-packages
    /// archive), or the invoker said so in an `--inputs` manifest. A
    /// `hirsel.hcfg` member or a published archive never is, whatever its name
    /// (launch.md, "Private prefix").
    #[serde(default)]
    pub toolchain: bool,
}

#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct PackageNamespace {
    #[serde(default)]
    pub version: Option<String>,
    /// Incoming workspace edges, with the consuming package, diagnostic label and kind mask.
    /// Consumer policy never enters package content, images or compiler keys.
    #[serde(skip)]
    pub authority: Vec<(PackageId, String, u32)>,
    /// Verified publication identity, retained on the request only. Images and
    /// checker keys use the published source inventory and resolved graph.
    #[serde(skip)]
    pub root: Option<hirsel_core_ids::ContentHash>,
    pub foreign: hirsel_core_ids::ContentHash,
    pub published_sources: Option<hirsel_core_ids::ContentHash>,
    /// Each alias this package's source names a dependency by (packages.md
    /// section 2); two aliases may name one dependency. A dependency no alias
    /// names is named by the last `/` component of its package name.
    #[serde(default)]
    pub aliases: std::collections::BTreeMap<String, PackageId>,
    /// Declared test-only heads, including those not bound by this request.
    #[serde(skip)]
    pub test_aliases: std::collections::BTreeSet<String>,

    #[serde(skip)]
    pub foreign_inputs: std::collections::BTreeMap<Vec<String>, ForeignModuleCapture>,
    /// The selected package's declarations. Like entry grants, these do not enter C.
    #[serde(skip)]
    pub program_exports: std::collections::BTreeMap<String, ProgramExport>,
    /// `hirsel.hcfg` `stated_loops`: every `loop` and `while` in this package's own
    /// sources, its `tests.sources` too, states `limit` or `forever` (LANG-16). Like
    /// `description`, it is outside canonical library content: a published copy and a
    /// dependency never carry it.
    #[serde(skip)]
    pub stated_loops: bool,
}

#[derive(Clone, Debug, serde::Serialize)]
pub struct ProgramExport {
    pub path: hirsel_core_ids::DefPath,
    pub role: ProgramExportRole,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize)]
pub enum ProgramExportRole {
    Replay,
    Publish,
}
#[derive(Clone, Debug)]
pub struct ForeignArchiveCapture {
    pub path: String,
    pub pin: Sha256Digest,
    /// Declared system libraries for this archive row, in ascending order bytewise (FFI-2, FFI-3).
    /// Always empty for a contained module.
    pub system: Vec<String>,
    pub bytes: std::sync::Arc<[u8]>,
}

/// A foreign module's code: pinned archives per target (FFI-2, FFI-3), or one
/// pinned WebAssembly module that every target runs contained (FFI-10).
#[derive(Clone, Debug)]
pub enum ForeignCode {
    Native {
        thread: hirsel_core_ids::ForeignThread,
        archives: std::collections::BTreeMap<String, ForeignArchiveCapture>,
    },
    /// The pinned module and its static import bindings: each Wasm
    /// namespace, in byte order, names an ordinary module of the same
    /// package by its path components (FFI-11).
    Wasm {
        module: ForeignArchiveCapture,
        imports: std::collections::BTreeMap<String, Vec<String>>,
    },
}

/// How a foreign module's code runs: linked into the program with a thread
/// declaration (FFI-2), or as a contained WebAssembly instance (FFI-10).
#[derive(
    Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, serde::Serialize, serde::Deserialize,
)]
pub enum Containment {
    Native(ForeignThread),
    Wasm,
}

impl Containment {
    pub fn name(self) -> &'static str {
        match self {
            Self::Native(_) => "Native",
            Self::Wasm => "Wasm",
        }
    }
}

#[derive(Clone, Debug)]
pub struct ForeignModuleCapture {
    pub symbols: String,
    pub code: ForeignCode,
}

impl ForeignModuleCapture {
    pub fn containment(&self) -> Containment {
        match self.code {
            ForeignCode::Native { thread, .. } => Containment::Native(thread),
            ForeignCode::Wasm { .. } => Containment::Wasm,
        }
    }

    pub fn thread(&self) -> hirsel_core_ids::ForeignThread {
        match self.code {
            ForeignCode::Native { thread, .. } => thread,
            ForeignCode::Wasm { .. } => hirsel_core_ids::ForeignThread::Any,
        }
    }

    /// The archive rows of a native module; a contained module has none.
    pub fn archives(&self) -> Option<&std::collections::BTreeMap<String, ForeignArchiveCapture>> {
        match &self.code {
            ForeignCode::Native { archives, .. } => Some(archives),
            ForeignCode::Wasm { .. } => None,
        }
    }

    pub fn wasm(&self) -> Option<&ForeignArchiveCapture> {
        match &self.code {
            ForeignCode::Native { .. } => None,
            ForeignCode::Wasm { module, .. } => Some(module),
        }
    }

    /// The static import bindings of a contained module (FFI-11).
    pub fn imports(&self) -> Option<&std::collections::BTreeMap<String, Vec<String>>> {
        match &self.code {
            ForeignCode::Native { .. } => None,
            ForeignCode::Wasm { imports, .. } => Some(imports),
        }
    }
}

pub struct ParsedModule {
    pub module: ModulePath,
    pub file: PathBuf,
    pub parsed: ParseOutput,
}
use crate::{ModuleId, ModulePath, NameIndex};
/// Expand a declaration against the compilation's std, including when only its
/// caller or a dependency binds std. Generated package qualifiers cannot be
/// written in source, so they do not add names to the declaring package.
pub fn codec_derive(package: &PackageId, modules: &[String], has_std: bool) -> Option<Derive> {
    let codec = if package.package_is("std", "1") {
        if modules == ["codec"] { "" } else { "codec." }
    } else if has_std {
        "pkg$std$1.codec."
    } else {
        return None;
    };
    let mut path = package.name.clone();
    for m in modules {
        path.push('.');
        path.push_str(m);
    }
    Some(Derive {
        codec: codec.into(),
        package: package.name.clone(),
        path,
    })
}

/// The parse of one module's bytes, with the codec derive's items when `derive` is set.
pub fn parse_module(
    bytes: &[u8],
    mode: ParseMode,
    symbols: &mut Symbols,
    derive: Option<&Derive>,
) -> ParseOutput {
    let _ice = hirsel_core_ids::ice::enter(hirsel_core_ids::ice::Phase::Parse, None);
    let output = parse_bytes(bytes, mode, symbols);
    match derive {
        Some(d) if mode != ParseMode::Foreign => {
            hirsel_core_syntax::derive(output, mode, symbols, d)
        }
        _ => output,
    }
}

#[cfg(unix)]
pub fn source_directory_stamp(
    dir: &Path,
    exclude_tests: bool,
) -> hirsel_core_ids::input_watch::Stamp {
    source_entries(dir, exclude_tests, false).map_or_else(
        |error| watch_read_error(&error),
        |entries| source_entries_stamp(&entries),
    )
}

#[cfg(unix)]
fn watch_read_error(error: &std::io::Error) -> hirsel_core_ids::input_watch::Stamp {
    use hirsel_core_ids::input_watch::Stamp;
    if matches!(
        error.kind(),
        std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
    ) {
        Stamp::Missing
    } else {
        Stamp::Unreadable
    }
}

#[cfg(unix)]
fn source_entries_stamp(
    entries: &[(std::fs::DirEntry, bool)],
) -> hirsel_core_ids::input_watch::Stamp {
    use std::os::unix::ffi::OsStrExt;
    let names = entries.iter().map(|(entry, directory)| {
        let mut bytes = vec![u8::from(*directory)];
        bytes.extend(entry.file_name().as_bytes());
        bytes
    });
    let names: Vec<_> = names.collect();
    hirsel_core_ids::input_watch::Stamp::Content(hirsel_core_ids::ContentHash::of_parts(
        "hirsel.watch-directory.v1",
        names.iter().map(Vec::as_slice),
    ))
}

// One directory that the directory convention actually reads. The same
// selection defines the compiler input and the watch membership stamp.
fn source_entries(
    dir: &Path,
    exclude_tests: bool,
    _record: bool,
) -> std::io::Result<Vec<(std::fs::DirEntry, bool)>> {
    let list = || {
        let mut entries = std::fs::read_dir(dir)?.collect::<Result<Vec<_>, _>>()?;
        entries.sort_by_key(|e| e.file_name());
        let mut selected = Vec::new();
        for entry in entries {
            let kind = entry.file_type()?;
            if kind.is_dir() {
                if !exclude_tests || entry.file_name() != "tests" {
                    selected.push((entry, true));
                }
            } else if entry.path().extension().is_some_and(|x| x == "hirsel")
                && (kind.is_file() || (kind.is_symlink() && entry.path().metadata()?.is_file()))
            {
                selected.push((entry, false));
            }
        }
        Ok(selected)
    };
    let entries = list();
    #[cfg(unix)]
    if _record {
        use hirsel_core_ids::input_watch::{self, Kind};
        input_watch::record(dir, Kind::Directory { exclude_tests }, || {
            entries
                .as_ref()
                .map_or_else(watch_read_error, |entries| source_entries_stamp(entries))
        });
    }
    entries
}

impl PackageManifest {
    /// The compiler's location-independent name for a source file.
    pub fn source_identity(
        &self,
        source: &ModuleSource,
        manifest_name: Option<&str>,
    ) -> std::io::Result<String> {
        const MAPPED: &str = "@module";
        let toolchain = self.toolchain
            || self.package.package_is("std", "1")
            || self.package.package_is("core", "1");
        let relative = source
            .package_path
            .as_deref()
            .or_else(|| {
                manifest_name.filter(|path| {
                    !toolchain
                        && hirsel_core_ids::source::relative(path)
                        && path.split('/').next() != Some(MAPPED)
                })
            })
            .map(str::to_owned)
            .or_else(|| {
                // Loose inputs outside the manifest have no physical package
                // root. Keep every module component in their logical path.
                let file = source.file.file_name()?.to_str()?;
                let mut path: Vec<_> = source.modules.iter().map(String::as_str).collect();
                if path
                    .last()
                    .is_some_and(|module| file.strip_suffix(".hirsel") == Some(*module))
                {
                    return Some(format!("{}.hirsel", path.join("/")));
                }
                // The prefix keeps mapped files distinct from directory paths.
                path.insert(0, MAPPED);
                path.push(file);
                Some(path.join("/"))
            })
            .filter(|path| hirsel_core_ids::source::relative(path))
            .ok_or_else(|| std::io::Error::other("source has no package-relative path"))?;
        let name = hirsel_core_ids::source::name(&self.package, &relative, toolchain);
        hirsel_core_ids::source::split(&name)
            .ok_or_else(|| std::io::Error::other("source has no logical package identity"))?;
        Ok(name)
    }

    /// Make a manifest from the physical paths and dotted modules of a package inventory.
    pub fn mapped(
        root: &Path,
        package: PackageId,
        mapping: Vec<(String, String)>,
        signatures: bool,
        dependencies: Vec<PackageId>,
    ) -> Self {
        let sources = mapping
            .into_iter()
            .map(|(path, module)| ModuleSource {
                file: root.join(&path),
                package_path: Some(path),
                modules: module.split('.').map(str::to_owned).collect(),
                signatures,
                foreign: None,
                captured: None,
            })
            .collect();
        Self {
            package,
            sources,
            dependencies,
            namespace: None,
            toolchain: false,
            comptime: Default::default(),
        }
    }

    /// Explicit directory-tool convention: relative path components name modules.
    /// Drivers with another manifest format supply their own `sources` instead.
    pub fn directory(root: &Path, package: PackageId, signatures: bool) -> std::io::Result<Self> {
        fn walk(
            root: &Path,
            dir: &Path,
            out: &mut Vec<ModuleSource>,
            signatures: bool,
            library: bool,
        ) -> std::io::Result<()> {
            let exclude_tests = library && dir == root;
            let entries = source_entries(dir, exclude_tests, true)?;
            for (entry, directory) in entries {
                let path = entry.path();
                if directory {
                    walk(root, &path, out, signatures, library)?;
                } else {
                    let relative = path
                        .strip_prefix(root)
                        .expect("walk stays under root")
                        .with_extension("");
                    let modules = relative
                        .components()
                        .map(|c| {
                            c.as_os_str().to_str().map(str::to_owned).ok_or_else(|| {
                                std::io::Error::new(
                                    std::io::ErrorKind::InvalidData,
                                    "module path is not UTF-8",
                                )
                            })
                        })
                        .collect::<Result<Vec<_>, _>>()?;
                    out.push(ModuleSource {
                        foreign: None,
                        captured: None,
                        package_path: None,
                        file: path,
                        modules,
                        signatures,
                    });
                }
            }
            Ok(())
        }
        let mut sources = vec![];
        walk(root, root, &mut sources, signatures, package.name == "core")?;
        Ok(Self {
            package,
            sources,
            dependencies: vec![],
            namespace: None,
            toolchain: false,
            comptime: Default::default(),
        })
    }
    pub fn read(&self, symbols: &mut Symbols, has_std: bool) -> std::io::Result<Vec<ParsedModule>> {
        self.intern(symbols);
        self.sources
            .iter()
            .map(|s| {
                let bytes = s.read()?;
                Ok(ParsedModule {
                    module: ModulePath {
                        package: self.package.clone(),
                        modules: s.modules.clone(),
                    },
                    file: s.file.clone(),
                    parsed: parse_module(
                        &bytes,
                        s.mode(),
                        symbols,
                        codec_derive(&self.package, &s.modules, has_std).as_ref(),
                    ),
                })
            })
            .collect()
    }
}

/// The name of a package's root module: the last `/` component of its name.
pub fn short_name(package: &str) -> &str {
    package.rsplit('/').next().unwrap_or(package)
}

impl PackageManifest {
    /// The names `dependency` has in this package's source: its aliases when the
    /// manifest gives any, else the last `/` component of its package name.
    pub fn aliases<'a>(&'a self, dependency: &'a PackageId) -> Vec<&'a str> {
        let aliases: Vec<&str> = self
            .namespace
            .iter()
            .flat_map(|namespace| &namespace.aliases)
            .filter(|(_, bound)| *bound == dependency)
            .map(|(alias, _)| alias.as_str())
            .collect();
        if aliases.is_empty() {
            vec![short_name(&dependency.name)]
        } else {
            aliases
        }
    }

    pub fn intern(&self, symbols: &mut Symbols) {
        symbols.intern(&self.package.name);
        symbols.intern(short_name(&self.package.name));
        symbols.intern(&self.package.version);
        for d in &self.dependencies {
            symbols.intern(&d.name);
            for alias in self.aliases(d) {
                symbols.intern(alias);
            }
            symbols.intern(&d.version);
        }
        if let Some(namespace) = &self.namespace {
            for alias in &namespace.test_aliases {
                symbols.intern(alias);
            }
        }
        for s in &self.sources {
            for name in &s.modules {
                symbols.intern(name);
            }
        }
    }
}
/// A manifest names a dependency that neither the request nor the index binds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UnboundDependency {
    pub package: PackageId,
    pub dependency: PackageId,
}
impl std::fmt::Display for UnboundDependency {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "package {}@{} depends on {}@{}, which the inputs do not list",
            self.package.name, self.package.version, self.dependency.name, self.dependency.version
        )
    }
}
impl std::error::Error for UnboundDependency {}
impl From<UnboundDependency> for std::io::Error {
    fn from(refusal: UnboundDependency) -> Self {
        std::io::Error::other(refusal)
    }
}

impl NameIndex {
    /// External package discovery is converted once, before header indexing.
    /// An `--inputs` manifest is outside input: a dependency it names must be one
    /// of its packages (or already indexed), else the request is refused. The
    /// index is left partly extended on refusal; callers discard it.
    pub fn add_manifests(
        &mut self,
        manifests: &[PackageManifest],
    ) -> Result<Vec<ModuleId>, UnboundDependency> {
        let packages: Vec<_> = manifests
            .iter()
            .map(|m| {
                self.add_package(
                    self.symbols.find(&m.package.name).unwrap(),
                    self.symbols.find(short_name(&m.package.name)).unwrap(),
                    self.symbols.find(&m.package.version).unwrap(),
                    m.toolchain,
                )
            })
            .collect();
        for (m, &p) in manifests.iter().zip(&packages) {
            self.packages[p.0 as usize].comptime = m.comptime;
            self.packages[p.0 as usize].stated_loops =
                m.namespace.as_ref().is_some_and(|n| n.stated_loops);
            let mut deps = Vec::with_capacity(m.dependencies.len());
            for d in &m.dependencies {
                let key = self
                    .symbols
                    .find(&d.name)
                    .zip(self.symbols.find(&d.version))
                    .and_then(|(name, version)| self.package(name, version))
                    .ok_or_else(|| UnboundDependency {
                        package: m.package.clone(),
                        dependency: d.clone(),
                    })?;
                for alias in m.aliases(d) {
                    deps.push((self.symbols.find(alias).unwrap(), key));
                }
            }
            self.set_dependencies(p, deps);
            if let Some(namespace) = &m.namespace {
                self.mark_test_aliases(p, &namespace.test_aliases);
            }
        }
        let source_count = manifests.iter().map(|m| m.sources.len()).sum();
        let mut modules = Vec::with_capacity(source_count);
        let mut path = Vec::new();
        for (m, p) in manifests.iter().zip(packages) {
            for s in &m.sources {
                path.clear();
                path.extend(s.modules.iter().map(|n| self.symbols.find(n).unwrap()));
                let module = self.add_module(p, &path);
                if let Some(containment) = s.foreign {
                    self.mark_foreign_module(module, containment);
                }
                modules.push(module);
            }
        }
        Ok(modules)
    }
    pub fn module(&self, path: &ModulePath) -> Option<ModuleId> {
        let p = self.package(
            self.symbols.find(&path.package.name)?,
            self.symbols.find(&path.package.version)?,
        )?;
        let mut m = self.packages[p.0 as usize].root;
        for name in &path.modules {
            m = self.child(m, self.symbols.find(name)?)?;
        }
        Some(m)
    }
}
