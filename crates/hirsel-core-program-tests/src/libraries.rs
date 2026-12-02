use crate::{package, repo, std_manifest};
use hirsel_core_ids::{ContentHash, PackageId};
use hirsel_core_resolve::{Containment, ModuleSource, PackageManifest, PackageNamespace};
use hirsel_pkg::package_content::{Binding, Content, Root};
use hirsel_pkg::package_dir::{MANIFEST, PackageDir};
use hirsel_pkg::package_lock::{Row, old_rows};
use hirsel_pkg::package_manifest::{Code, Dependency, Manifest, name::Version};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;
use std::sync::LazyLock;

#[cfg(test)]
pub(super) fn library_id(name: &str) -> PackageId {
    if matches!(name, "core" | "std") {
        return package(name);
    }
    LOCK.iter()
        .find(|(_, row)| row.source.strip_prefix("member:") == Some(name))
        .map(|(id, _)| id.clone())
        .unwrap_or_else(|| panic!("{name}: no member in core/programs/hirsel.lock"))
}

pub(super) fn load_libraries(roots: impl IntoIterator<Item = PackageId>) -> Vec<PackageManifest> {
    let core = package("core");
    let std = package("std");
    let mut pending = roots.into_iter().collect::<Vec<_>>();
    let mut loaded = BTreeSet::new();
    let mut packages = Vec::new();
    while let Some(id) = pending.pop() {
        if id == core || !loaded.insert(id.clone()) {
            continue;
        }
        let manifest = if id == std {
            std_manifest()
        } else {
            let row = &LOCK[&id];
            if let Some(member) = row.source.strip_prefix("member:") {
                member_manifest(&repo().join("core/programs").join(member))
            } else {
                published_manifest(
                    row.root
                        .expect("published fixture dependency must be pinned"),
                )
            }
        };
        assert_eq!(manifest.package, id);
        if let Some(namespace) = &manifest.namespace {
            for (dependency, pin) in &namespace.published_bindings {
                assert_eq!(
                    LOCK[dependency].root.map(|root| ContentHash(root.0)),
                    Some(*pin),
                    "{id:?}: {dependency:?} pin disagrees with core/programs/hirsel.lock"
                );
            }
        }
        pending.extend(manifest.dependencies.iter().cloned());
        packages.push(manifest);
    }
    packages
}

static LOCK: LazyLock<BTreeMap<PackageId, Row>> = LazyLock::new(|| {
    let path = repo().join("core/programs/hirsel.lock");
    old_rows(&read(&path))
        .unwrap_or_else(|| panic!("{}: invalid lock", path.display()))
        .into_iter()
        .map(|(id, row)| (id.compiler_id(), row))
        .collect()
});

fn member_manifest(root: &Path) -> PackageManifest {
    let path = root.join(MANIFEST);
    hirsel_core_eval::validate::install();
    let manifest = Manifest::parse(&read(&path), &path)
        .unwrap()
        .package
        .unwrap();
    let mut namespace = PackageNamespace::default();
    let mut dependencies = vec![package("core")];
    for (alias, binding) in manifest.dependencies {
        let (id, pin) = match binding {
            Dependency::Toolchain(id) | Dependency::Member(id, _, _) => (id, None),
            Dependency::Published(id, pin, _, _) => (id, Some(pin)),
            Dependency::Inherited => {
                panic!("{}: inherited fixture dependency {alias}", path.display())
            }
        };
        let id = id.compiler_id();
        if let Some(pin) = pin {
            namespace
                .published_bindings
                .insert(id.clone(), ContentHash(pin.0));
        }
        namespace.aliases.insert(alias, id.clone());
        if !dependencies.contains(&id) {
            dependencies.push(id);
        }
    }
    let sources = manifest
        .sources
        .into_iter()
        .map(|(file, modules)| ModuleSource {
            foreign: manifest
                .foreign
                .get(&modules)
                .map(|foreign| match &foreign.code {
                    Code::Native { thread, .. } => Containment::Native(*thread),
                    Code::Wasm(_) => Containment::Wasm,
                }),
            captured: None,
            file: root.join(file),
            modules,
            signatures: false,
        })
        .collect();
    PackageManifest {
        namespace: Some(namespace),
        package: manifest.id.compiler_id(),
        sources,
        dependencies,
        toolchain: true,
    }
}

fn published_manifest(root: Root) -> PackageManifest {
    let digest = ContentHash(root.0).to_string();
    let path = repo()
        .join("core/vendor")
        .join(&digest[..2])
        .join(&digest[2..]);
    let bytes = read(&path);
    assert_eq!(
        Root::of(&bytes),
        root,
        "{}: incorrect library root",
        path.display()
    );
    let content = Content::decode_as(&bytes.into(), false)
        .unwrap_or_else(|error| panic!("{}: {error}", path.display()));
    let bindings = content.bindings.iter().map(|(alias, (id, binding))| {
        let pin = match binding {
            Binding::Floor { .. } => {
                let row = &LOCK[&id.compiler_id()];
                let root = row.root.unwrap();
                let version = Version::parse(row.version.as_deref().unwrap()).unwrap();
                assert!(
                    binding.accepts(root, &version),
                    "{}: lock does not satisfy {id}",
                    content.id
                );
                Some(root)
            }
            _ => binding.root(),
        };
        (alias.as_str(), id, pin)
    });
    PackageDir::manifest_from_content(&content, None, Some(root), bindings, None)
}

fn read(path: &Path) -> Vec<u8> {
    fs::read(path).unwrap_or_else(|error| panic!("{}: {error}", path.display()))
}
