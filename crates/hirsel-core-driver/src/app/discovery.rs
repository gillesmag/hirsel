use super::{
    Diagnostic, Span,
    eval::{Source, composition},
};
use hirsel_core_resolve::PackageManifest;
use hirsel_pkg::{package_dir::MANIFEST, package_files::walk, package_workspace::Workspace};
use hirsel_pkg_registry::{
    package_lock::Lock, package_resolve::Resolution, package_sources::PackageSources,
};
use std::path::{Path, PathBuf};

pub enum Discovery {
    Ordinary(PathBuf),
    Composition(Box<Capture>),
}

pub struct Capture {
    pub(super) source: Source,
    pub(super) resolution: Resolution,
    pub(super) lock: Option<std::sync::Arc<[u8]>>,
    pub(super) explicit: bool,
    pub(super) path: PathBuf,
    pub(super) bytes: Vec<u8>,
}

impl Capture {
    pub fn path(&self) -> &Path {
        &self.path
    }
    pub fn root(&self) -> &Path {
        &self.resolution.workspace.directory
    }
    pub fn resolution(&self) -> &Resolution {
        &self.resolution
    }

    pub(super) fn helpers(&self) -> Result<Vec<PackageManifest>, Diagnostic> {
        let workspace = &self.resolution.workspace;
        let mut helpers = Vec::new();
        // Only the owning package can contribute modules. No sibling is an implicit import.
        if let Some(id) = &workspace.member {
            fn short(name: &str) -> &str {
                name.rsplit('/').next().unwrap_or(name)
            }
            let needed = workspace.members.get(id).is_some_and(|member| {
                self.source
                    .referenced_roots
                    .contains(short(&member.package.id.name))
                    || member
                        .package
                        .dependencies
                        .iter()
                        .any(|(alias, _)| self.source.referenced_roots.contains(alias))
                    || member
                        .edges
                        .keys()
                        .any(|dep| self.source.referenced_roots.contains(short(&dep.name)))
            });
            if !needed {
                return Ok(helpers);
            }
            let directory = self
                .resolution
                .package_dir(id, false, crate::installation::installed_packages)
                .map_err(|e| self.source.sites[0].error("APP-IMPORT", e.to_string()))?;
            helpers.extend(directory.dependencies);
            helpers.push(directory.package);
        }
        Ok(helpers)
    }
}

/// A directory examines exactly its own default. Ancestors are used only to establish
/// the package context for a file the caller explicitly named.
pub fn discover(invocation: &Path, position: &Path) -> Result<Discovery, Diagnostic> {
    discover_in(invocation, position, None)
}

/// Like [`discover`], but resolves workspace package dependencies against the caller's
/// [`PackageSources`] (honoring `--package-store`, transport mode, and registry bindings).
pub fn discover_with_sources(
    invocation: &Path,
    position: &Path,
    store: PackageSources,
) -> Result<Discovery, Diagnostic> {
    discover_in(invocation, position, Some(store))
}

fn discover_in(
    invocation: &Path,
    position: &Path,
    store: Option<PackageSources>,
) -> Result<Discovery, Diagnostic> {
    let selected = invocation.join(position);
    let at = Span {
        source: selected.clone(),
        line: 1,
        column: 1,
        start: 0,
        end: 0,
    };
    let fail = |e: std::io::Error| at.error("APP-DISCOVERY", e.to_string());
    let selected = selected.canonicalize().map_err(fail)?;
    let explicit = selected.is_file();
    let directory = if explicit {
        selected
            .ancestors()
            .skip(1)
            .find(|p| p.join(MANIFEST).is_file())
    } else {
        Some(selected.as_path()).filter(|p| p.join(MANIFEST).is_file())
    };
    let Some(directory) = directory else {
        return Ok(Discovery::Ordinary(selected));
    };
    let path = if explicit {
        selected.clone()
    } else {
        directory.join("app.hirsel")
    };
    if !explicit && !path.try_exists().map_err(fail)? {
        return Ok(Discovery::Ordinary(selected));
    }
    if path.extension().is_none_or(|e| e != "hirsel") || !path.is_file() || path.is_symlink() {
        return Err(at.error("APP-DISCOVERY", "expected a regular Hirsel source"));
    }
    let workspace = Workspace::discover_for(directory, false)
        .map_err(|e| at.error("APP-DISCOVERY", e.to_string()))?
        .ok_or_else(|| at.error("APP-DISCOVERY", "missing manifest"))?;
    let relative = path
        .strip_prefix(&workspace.directory)
        .map_err(|_| at.error("APP-DISCOVERY", "source outside workspace"))?;
    let mut claims = workspace.members.values().filter_map(|m| {
        let file = relative.strip_prefix(&m.directory).ok()?.to_str()?;
        m.content.files.get(file).or_else(|| m.tests.get(file))
    });
    let claimed = claims.next();
    if claims.next().is_some() {
        return Err(at.error("APP-DISCOVERY", "multiple source claims"));
    }
    if claimed.is_some() && !explicit {
        return Ok(Discovery::Ordinary(selected));
    }
    let bytes = if let Some(source) = claimed {
        source.bytes.to_vec()
    } else {
        walk(&workspace.root, relative)
            .and_then(|f| f.read_vec(4 << 20))
            .map_err(|e| at.error("APP-DISCOVERY", e.explain("workspace", "a source file")))?
            .0
    };
    let text = std::str::from_utf8(&bytes)
        .map_err(|_| at.error("APP-DISCOVERY", "invalid source encoding"))?;
    let Some(source) = composition(&path, text, explicit)? else {
        return Ok(Discovery::Ordinary(selected));
    };
    if claimed.is_some() {
        return Err(at.error("APP-DISCOVERY", "composition is already mapped as a module"));
    }
    let invalid = |e: String| at.error("APP-PACKAGE", e);
    let lock = Lock::capture(&workspace).map_err(invalid)?;
    let store = match store {
        Some(store) => store,
        None => PackageSources::new(None).map_err(|e| invalid(e.into()))?,
    };
    let resolution =
        Resolution::resolve(workspace, store, true).map_err(|e| invalid(e.to_string()))?;
    if lock.is_some() {
        Lock::compare_captured(
            &resolution,
            hirsel_pkg::package_lock::Mode::FROZEN,
            lock.as_ref(),
        )
        .map_err(invalid)?;
    }
    Ok(Discovery::Composition(Box::new(Capture {
        source,
        resolution,
        path,
        explicit,
        bytes,
        lock: lock.map(|l| l.bytes),
    })))
}
