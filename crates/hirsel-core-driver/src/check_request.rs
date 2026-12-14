//! The source and library inputs of a compiler request.
use crate::{CorpusManifest, DefPath, LibraryInput, PackageManifest, PackageProduct, package};
use std::{
    io,
    path::{Path, PathBuf},
};

/// All producers are enumerated before any stage runs. Explicit manifests can select
/// another source convention; the CLI's directory convention names a module per file.
#[derive(Clone)]
pub struct CheckRequest {
    pub inputs: CorpusManifest,
    pub store: PathBuf,
    pub library: LibraryInput,
    pub entry: Option<DefPath>,
    /// The directory of the explicit manifest `inputs` was read from. A
    /// diagnostic and a native site name a file of the request by its path
    /// relative to it, so two files of one module have two names. Without a
    /// manifest, diagnostics use the module name.
    pub manifest: Option<PathBuf>,
}
impl CheckRequest {
    pub fn capture_sources(&mut self) -> io::Result<()> {
        for package in &mut self.inputs.packages {
            for source in &mut package.sources {
                use hirsel_core_ids::input_watch::{self, Kind, Stamp};
                if source.captured.is_some() && !input_watch::active() {
                    continue;
                }
                let read = source.read();
                if let Some(path) = source.disk_path() {
                    let is_source = source.mode() == hirsel_core_syntax::ParseMode::Source;
                    let kind = if is_source { Kind::Source } else { Kind::File };
                    input_watch::record(path, kind, || match &read {
                        Ok(bytes) => {
                            let raw = hirsel_core_ids::ContentHash::of_bytes(bytes);
                            let digest = if is_source {
                                source_layout(source.mode(), bytes, raw)
                            } else {
                                raw
                            };
                            Stamp::Content(digest)
                        }
                        Err(error) if error.kind() == io::ErrorKind::NotFound => Stamp::Missing,
                        Err(_) => Stamp::Unreadable,
                    });
                }
                if source.captured.is_none() {
                    source.captured = Some(hirsel_core_resolve::CapturedSource {
                        on_disk: true,
                        bytes: read?,
                        name: source.name(self.manifest.as_deref())?,
                        test: false,
                    });
                }
            }
        }
        Ok(())
    }
    pub fn source_std(root: &Path) -> io::Result<PackageManifest> {
        let std = hirsel_config_schema::std_package(root)?;
        Ok(PackageManifest {
            comptime: std.comptime_envelope(),
            ..PackageManifest::mapped(
                root,
                package("std"),
                std.sources,
                true,
                vec![package("core")],
            )
        })
    }

    fn library_packages(
        libraries: Option<&Path>,
        needs_std: bool,
    ) -> io::Result<Vec<PackageManifest>> {
        let core = match libraries {
            Some(root) => PackageManifest::directory(&root.join("core"), package("core"), true)?,
            None => PackageProduct::bundled_manifest(Path::new("core/core")),
        };
        let mut packages = vec![core];
        if needs_std {
            packages.push(match libraries {
                Some(root) => Self::source_std(&root.join("std"))?,
                None => PackageProduct::bundled_std_manifest(Path::new("core/std")),
            });
        }
        Ok(packages)
    }

    pub fn libraries(libraries: &Path, store: &Path) -> io::Result<Self> {
        Self::library_request(Some(libraries), store)
    }

    pub fn library_request(libraries: Option<&Path>, store: &Path) -> io::Result<Self> {
        Ok(Self {
            manifest: None,
            inputs: CorpusManifest {
                core: package("core"),
                packages: Self::library_packages(libraries, true)?,
            },
            store: store.to_owned(),
            library: LibraryInput::Sources,
            entry: None,
        })
    }

    pub fn program(dir: &Path, libraries: &Path, store: &Path) -> io::Result<Self> {
        Self::directory(dir, libraries, store)
    }

    pub fn directory(dir: &Path, libraries: &Path, store: &Path) -> io::Result<Self> {
        Self::from_app(
            hirsel_pkg_registry::package_resolve::open_directory(
                dir,
                Some(libraries),
                crate::install_info::installed_packages,
            )?,
            Some(libraries),
            store,
        )
    }

    pub fn from_app(
        app: hirsel_pkg::package_dir::PackageDir,
        libraries: Option<&Path>,
        store: &Path,
    ) -> io::Result<Self> {
        let mut packages = Self::library_packages(libraries, app.needs_std()?)?;
        packages.extend(app.dependencies);
        packages.push(app.package);
        Ok(Self {
            manifest: app.manifest,
            inputs: CorpusManifest {
                core: package("core"),
                packages,
            },
            store: store.to_owned(),
            library: LibraryInput::Sources,
            entry: Some(app.entry),
        })
    }
}

/// One captured source's part of the dev `Unchanged` key (launch.md, dev
/// rule 5): a source file's tokens with each token's line and column, so an
/// edit to plain `//` comments or trailing whitespace that moves no token
/// keeps the key, and the serving image's sites keep their positions. Other
/// parse modes, and text that does not lex cleanly, keep the byte digest.
pub(crate) fn source_layout(
    mode: hirsel_core_syntax::ParseMode,
    bytes: &[u8],
    digest: hirsel_core_ids::ContentHash,
) -> hirsel_core_ids::ContentHash {
    use hirsel_core_syntax::ParseMode;
    if mode != ParseMode::Source {
        return digest;
    }
    // `digest` is the bytes' own hash, so a resident worker lexes each
    // source text once rather than on every request.
    crate::working_sets::SOURCE_LAYOUTS
        .get_or(Some(digest), || {
            Ok::<_, std::convert::Infallible>(hirsel_core_syntax::source_layout::lexed_layout(
                bytes, digest,
            ))
        })
        .unwrap_or_else(|never| match never {})
}
