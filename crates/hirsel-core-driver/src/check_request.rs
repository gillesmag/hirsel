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
    /// manifest a file is named by its module, as the directory convention
    /// gives each file a module of its own.
    pub manifest: Option<PathBuf>,
}
impl CheckRequest {
    pub fn capture_sources(&mut self) -> io::Result<()> {
        for package in &mut self.inputs.packages {
            for source in &mut package.sources {
                if source.captured.is_none() {
                    source.captured = Some(hirsel_core_resolve::CapturedSource {
                        on_disk: true,
                        bytes: source.read()?,
                        name: source.name(self.manifest.as_deref())?,
                        package_path: None,
                        test: false,
                    });
                }
            }
        }
        Ok(())
    }
    pub fn source_std(root: &Path) -> io::Result<PackageManifest> {
        let mut manifest = PackageManifest::directory(root, package("std"), true)?;
        manifest.dependencies.push(package("core"));
        Ok(manifest)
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
            hirsel_pkg::package_resolve::open_directory(
                dir,
                crate::installation::installed_packages,
            )?,
            Some(libraries),
            store,
        )
    }

    pub fn from_app(
        mut app: hirsel_pkg::package_dir::PackageDir,
        libraries: Option<&Path>,
        store: &Path,
    ) -> io::Result<Self> {
        if let Some(root) = libraries {
            app.trust_library_root(root);
        }
        let mut packages = Self::library_packages(libraries, app.needs_std())?;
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
