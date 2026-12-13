use hirsel_core_ids::{ForeignThread, PackageId, Sha256Digest};
use hirsel_core_syntax::{Derive, ParseMode, ParseOutput, Symbols, parse_bytes};
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct ModuleSource {
    pub file: PathBuf,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub package_path: Option<String>,
    pub modules: Vec<String>,
    pub signatures: bool,
    #[serde(default)]
    pub foreign: Option<Containment>,
    #[serde(skip)]
    pub captured: Option<CapturedSource>,
}

#[derive(Clone, Debug)]
pub struct CapturedSource {
    pub bytes: bytes::Bytes,
    pub name: Option<String>,
    pub on_disk: bool,
    pub test: bool,
}

impl ModuleSource {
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
    /// True only for toolchain-supplied core packages or explicit `--inputs` manifests;
    /// never for `hirsel.hcfg` members or published archives.
    #[serde(default)]
    pub toolchain: bool,
}

#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct PackageNamespace {
    #[serde(default)]
    pub version: Option<String>,
    /// Consumer policy; excluded from package content, images and compiler keys.
    #[serde(skip)]
    pub authority: Vec<(PackageId, String, u32)>,
    /// Request-only publication identity; excluded from images and checker keys.
    #[serde(skip)]
    pub root: Option<hirsel_core_ids::ContentHash>,
    pub foreign: hirsel_core_ids::ContentHash,
    pub published_sources: Option<hirsel_core_ids::ContentHash>,
    #[serde(default)]
    pub aliases: std::collections::BTreeMap<String, PackageId>,
    #[serde(skip)]
    pub test_aliases: std::collections::BTreeSet<String>,

    #[serde(skip)]
    pub foreign_inputs: std::collections::BTreeMap<Vec<String>, ForeignModuleCapture>,
    /// Excluded from canonical library content.
    #[serde(skip)]
    pub program_exports: std::collections::BTreeMap<String, ProgramExport>,
    /// Excluded from canonical library content; published copies and dependencies never carry it.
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
    pub system: Vec<String>,
    pub bytes: std::sync::Arc<[u8]>,
}

#[derive(Clone, Debug)]
pub enum ForeignCode {
    Native {
        thread: hirsel_core_ids::ForeignThread,
        archives: std::collections::BTreeMap<String, ForeignArchiveCapture>,
    },
    Wasm {
        module: ForeignArchiveCapture,
        imports: std::collections::BTreeMap<String, Vec<String>>,
    },
}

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
/// Generated package qualifiers cannot be written in source, so they add no names to the declaring package.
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

pub fn short_name(package: &str) -> &str {
    package.rsplit('/').next().unwrap_or(package)
}

impl PackageManifest {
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
    /// On refusal the index may be partly extended and must be discarded.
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
