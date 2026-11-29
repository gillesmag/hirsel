use crate::package_resolve::Resolution;
use hirsel_pkg::package_content::Id;
use hirsel_pkg::package_dir::{PackageDir, ResolvedInputs};
use hirsel_pkg::package_store::PackageStore;
use hirsel_pkg::package_workspace::Workspace;
use std::path::Path;
pub(crate) fn open_directory(dir: &Path) -> std::io::Result<PackageDir> {
    let workspace =
        Workspace::discover(dir).map_err(|error| std::io::Error::other(error.to_string()))?;
    let Some(workspace) = workspace else {
        return PackageDir::convention(dir);
    };
    let selected = workspace.selected().map_err(std::io::Error::other)?.clone();
    let resolution = Resolution::resolve(workspace, PackageStore::new(None), false)
        .map_err(|error| std::io::Error::other(error.to_string()))?;
    resolution.package_dir(&selected, false)
}

impl Resolution {
    pub(crate) fn package_dir(
        &self,
        selected: &Id,
        include_tests: bool,
    ) -> std::io::Result<PackageDir> {
        PackageDir::from_resolution(
            self.inputs(),
            selected,
            include_tests,
            crate::installation::installed_packages,
        )
    }
    pub(crate) fn inputs(&self) -> ResolvedInputs<'_> {
        ResolvedInputs {
            workspace: &self.workspace,
            libraries: &self.libraries,
            toolchain: &self.toolchain,
            published: &self.published,
        }
    }
}
