use crate::{package, repo, std_manifest};
use hirsel_core_ids::PackageId;
use hirsel_core_resolve::PackageManifest;
use hirsel_pkg::package_content::Id;
use hirsel_pkg::package_store::Transport;
use hirsel_pkg::package_workspace::Workspace;
use hirsel_pkg_registry::package_resolve::Resolution;
use hirsel_pkg_registry::package_sources::PackageSources;
use std::collections::BTreeMap;
use std::sync::LazyLock;

static LIBRARIES: LazyLock<Resolution> = LazyLock::new(|| {
    let path = repo().join("core/programs");
    let workspace = Workspace::discover_for(&path, false)
        .unwrap_or_else(|error| panic!("{}: {error}", path.display()))
        .expect("core/programs workspace")
        .with_library_root(Some(&repo().join("core")));
    let empty = tempfile::tempdir().unwrap();
    let store = PackageSources::with_transport(Some(empty.path().to_owned()), Transport::offline())
        .unwrap();
    Resolution::resolve(workspace, store, true)
        .unwrap_or_else(|error| panic!("{}: {error}", path.display()))
});

#[cfg(test)]
pub(super) fn library_id(name: &str) -> Option<PackageId> {
    if matches!(name, "core" | "std") {
        return Some(package(name));
    }
    LIBRARIES
        .workspace
        .members
        .values()
        .find(|member| member.directory == std::path::Path::new(name))
        .map(|member| member.package.id.compiler_id())
        .or_else(|| {
            let mut bindings = LIBRARIES
                .workspace
                .members
                .values()
                .filter_map(|member| member.aliases.get(name));
            let id = bindings.next()?;
            bindings
                .all(|candidate| candidate == id)
                .then(|| id.compiler_id())
        })
}

pub(super) fn load_libraries(roots: impl IntoIterator<Item = PackageId>) -> Vec<PackageManifest> {
    let core = package("core");
    let std = package("std");
    let mut packages = BTreeMap::new();
    let mut needs_std = false;
    for id in roots {
        if id == std {
            needs_std = true;
        } else if id != core && !packages.contains_key(&id) {
            let selected = Id {
                name: id.name,
                major: id.version.parse().expect("package major version"),
            };
            let app = LIBRARIES
                .package_dir(&selected, false, || Ok(None))
                .unwrap_or_else(|error| panic!("{selected}: {error}"));
            for manifest in std::iter::once(app.package).chain(app.dependencies) {
                needs_std |= manifest.dependencies.contains(&std);
                packages.insert(manifest.package.clone(), manifest);
            }
        }
    }
    if needs_std {
        packages.insert(std, std_manifest());
    }
    packages.into_values().collect()
}
