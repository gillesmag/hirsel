use super::Resolution;
use crate::package_content::Id;
use crate::package_dir::PackageDir;
use crate::package_sources::PackageSources;
use crate::package_workspace::Workspace;
use std::path::Path;

impl Resolution {
    fn directory(&self) -> hirsel_pkg::package_dir::ResolvedDirectory<'_> {
        hirsel_pkg::package_dir::ResolvedDirectory {
            workspace: &self.workspace,
            libraries: &self.libraries,
            toolchain: &self.toolchain,
            published: &self.published,
        }
    }

    pub fn package_dir(
        &self,
        selected: &Id,
        include_tests: bool,
        installed: impl Fn() -> std::io::Result<Option<crate::installed::InstalledPackages>>,
    ) -> std::io::Result<PackageDir> {
        self.directory()
            .package_dir(selected, include_tests, installed)
    }

    pub fn package_dir_cached(
        &self,
        selected: &Id,
        include_tests: bool,
        installed: impl Fn() -> std::io::Result<Option<crate::installed::InstalledPackages>>,
        cache: Option<&mut crate::installed::PackageCache>,
    ) -> std::io::Result<PackageDir> {
        self.directory()
            .package_dir_cached(selected, include_tests, installed, cache)
    }
}

pub fn open_directory(
    dir: &Path,
    libraries: Option<&Path>,
    installed: impl Fn() -> std::io::Result<Option<crate::installed::InstalledPackages>>,
) -> std::io::Result<PackageDir> {
    let workspace =
        Workspace::discover(dir).map_err(|error| std::io::Error::other(error.to_string()))?;
    let Some(workspace) = workspace else {
        return PackageDir::convention(dir);
    };
    let workspace = workspace.with_library_root(libraries);
    let selected = workspace.selected().map_err(std::io::Error::other)?.clone();
    let store = PackageSources::new(None).map_err(std::io::Error::other)?;
    let resolution = Resolution::resolve(workspace, store, false)
        .map_err(|error| std::io::Error::other(error.to_string()))?;
    resolution.package_dir(&selected, false, installed)
}
