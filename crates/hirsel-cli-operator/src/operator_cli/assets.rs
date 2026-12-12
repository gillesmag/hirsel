//! Offline capture for deploy assets. Local files stay on disk until upload.
//! Library files retain only the selected bytes from verified package content.
use super::finite::Failure;
use super::{CHUNK, Source};
use crate::launcher::assets::{MAX_ASSET_BYTES, MAX_ASSET_FILES};
use crate::operator::{AssetFile, AssetManifest, Registration};
use hirsel_config_schema::{deployment, pkg_v1::Asset};
use hirsel_core_ids::hex;
use hirsel_core_ir::release_recipe::Recipe;
use hirsel_pkg::{
    package_content::{Content, Id, PathTree, check_identity},
    package_lock::{LockSource, Row, RowKind},
    package_manifest::{self, Dependency, GitSource, Selections, SourceLocation, name::Version},
    package_store::{Entry, PackageStore},
};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap};
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};

enum Blob {
    Local(PathBuf, u64),
    Library(Vec<u8>),
}

pub(crate) struct AssetBundle {
    pub manifest: AssetManifest,
    blobs: HashMap<[u8; 32], Blob>,
}

struct Libraries<'a> {
    dependencies: BTreeMap<String, Dependency>,
    selections: Selections,
    locked: Option<(&'a Source, &'a Row)>,
    store: PackageStore,
}

impl<'a> Libraries<'a> {
    fn new(registration: &Registration, source: Option<&'a Source>) -> Result<Self, String> {
        let package = deployment::member_package(&registration.desired, &registration.name)?;
        let mut dependencies = package_manifest::direct_dependencies(package.dependencies)?;
        let member_selections = package.selections.is_some();
        let mut selections = package_manifest::selections(package.selections.unwrap_or_default())?;
        let mut locked = None;
        if let Some(source) = source {
            let version = Version::parse(&package.version).ok_or("invalid package version")?;
            let member = Id {
                name: package.name,
                major: version.major,
            };
            let row = source
                .lock
                .get(&member)
                .filter(|row| {
                    matches!(&row.kind, RowKind::Member {version: v, dir, ..}
                    if v == &version && dir == &source.package)
                })
                .ok_or_else(|| format!("captured hirsel.lock does not identify member {member}"))?;
            locked = Some((source, row));
        }
        let workspace = match source.map(Source::workspace).transpose()?.flatten() {
            Some(root) => {
                if member_selections {
                    return Err("member selections belong on the workspace".into());
                }
                selections = root.selections.unwrap_or_default();
                root.workspace
            }
            None => None,
        };
        let mut edges = BTreeMap::new();
        for (alias, binding) in &mut dependencies {
            let from = if matches!(binding, Dependency::Inherited) {
                if let Some(inherited) = workspace.as_ref().and_then(|w| w.dependencies.get(alias))
                {
                    *binding = inherited.clone();
                }
                ""
            } else {
                source.map_or("", |s| s.package.as_str())
            };
            let Dependency::Published(id, pin, location, _) = binding else {
                continue;
            };
            if let Some(SourceLocation::Archive(path)) = location {
                *path = hirsel_pkg::package_workspace::archive_path(Path::new(from), path)
                    .ok_or_else(|| format!("{id}: invalid archive path {path}"))?;
            }
            let edge = (*pin, location.as_ref());
            if edges
                .insert(id.clone(), edge)
                .is_some_and(|prior| prior != edge)
            {
                return Err(format!("conflicting bindings of {id}"));
            }
        }
        Ok(Self {
            dependencies,
            selections,
            locked,
            store: PackageStore::new(None)?,
        })
    }

    fn read(&self, alias: &str) -> Result<Content, super::Error> {
        let Some(Dependency::Published(id, pin, locator, _)) = self.dependencies.get(alias) else {
            return Err(format!("{alias:?} is not a direct Published dependency").into());
        };
        let mut effective = locator.as_ref();
        if let Some((selected, location)) = self.selections.get(id) {
            if selected != pin {
                return Err(format!("{id}: selected root differs from direct pin {pin}").into());
            }
            effective = location.as_ref().or(effective);
        }
        let locked_version = if let Some((source, member)) = self.locked {
            match source.lock.get(id).map(|row| &row.kind) {
                Some(RowKind::Published {
                    root,
                    version,
                    source: origin,
                    ..
                }) if root == pin && member.edges.contains(id) => {
                    if let LockSource::Git { url, rev, dir } = origin {
                        let git = SourceLocation::Git(GitSource {
                            url: url.clone(),
                            rev: rev.clone(),
                            dir: dir.clone(),
                            reference: None,
                        });
                        if !self.store.supplies(Some(&git), *pin)? {
                            return Err(format!("{id}: missing locked Git proof for {pin}").into());
                        }
                    }
                    Some(version)
                }
                _ => {
                    return Err(format!(
                        "captured hirsel.lock does not bind {alias:?} to {id} {pin}"
                    )
                    .into());
                }
            }
        } else {
            None
        };
        if !self.store.supplies(effective, *pin)? {
            return Err(format!("{id}: missing locator proof for {pin}").into());
        }
        let library = match self.store.read(*pin)? {
            Entry::Present(library) => library,
            Entry::Missing => return Err(format!("{id} {pin} missing from package store").into()),
            Entry::Damaged => return Err(format!("{id} {pin} damaged in package store").into()),
        };
        check_identity(id, *pin, &library.content.id)?;
        if locked_version.is_some_and(|version| version != &library.content.version) {
            return Err(format!("{id}: captured hirsel.lock version differs from {pin}").into());
        }
        Ok(library.content)
    }
}

impl AssetBundle {
    pub(super) fn capture(
        base_dir: &Path,
        declared: &[Asset],
        registration: &Registration,
        source: Option<&Source>,
        recipe: Option<&Recipe>,
    ) -> Result<Self, Failure> {
        let mut roots = Vec::with_capacity(declared.len());
        let mut capture = Capture::default();
        let mut libraries = None;
        for entry in declared {
            match entry {
                Asset::LocalAssets { from, to } => {
                    let src = base_dir.join(from);
                    let meta = fs::symlink_metadata(&src).map_err(|e| {
                        Failure::input(
                            "assets",
                            format!("asset source `{from}` ({}): {e}", src.display()),
                        )
                    })?;
                    if meta.file_type().is_symlink() {
                        return Err(Failure::input(
                            "assets",
                            format!("asset source `{from}` must not be a symbolic link"),
                        ));
                    }
                    if !meta.is_dir() {
                        return Err(Failure::input(
                            "assets",
                            format!("asset source `{from}` must be a directory"),
                        ));
                    }
                    roots.push(to.clone());
                    capture.walk_dir(&src, to)?;
                }
                Asset::LibraryAssets {
                    dependency,
                    files,
                    to,
                } => {
                    if let Some(recipe) = recipe
                        && !recipe.launch.grants.iter().any(|grant| {
                            grant.kind == hirsel_core_ids::launch::GrantKind::Dir
                                && grant.values.iter().any(|slot| {
                                    hirsel_core_ids::launch::read_only_dir_path(slot) == Some(to)
                                })
                        })
                    {
                        return Err(Failure::input(
                            "assets",
                            format!("attested recipe requires ReadOnlyDir({to:?})"),
                        ));
                    }
                    if libraries.is_none() {
                        libraries = Some(
                            Libraries::new(registration, source)
                                .map_err(|e| Failure::input("assets", e))?,
                        );
                    }
                    let content = libraries
                        .as_ref()
                        .unwrap()
                        .read(dependency)
                        .map_err(|e| Failure::input("assets", e))?;
                    roots.push(to.clone());
                    for file in files {
                        let bytes = content.assets.get(file).ok_or_else(|| {
                            Failure::input(
                                "assets",
                                format!("{dependency:?} does not ship asset {file:?}"),
                            )
                        })?;
                        capture.charge(bytes.len())?;
                        capture.add(
                            format!("{to}/{file}"),
                            Sha256::digest(bytes).into(),
                            bytes.len() as u64,
                            || Blob::Library(bytes.to_vec()),
                        )?;
                    }
                }
            }
        }
        roots.sort();
        capture.files.sort_by(|a, b| a.path.cmp(&b.path));
        Ok(Self {
            manifest: AssetManifest {
                roots,
                files: capture.files,
            },
            blobs: capture.blobs,
        })
    }

    /// Stream the requested asset blobs in `wanted` order using bounded `CHUNK`-sized frames.
    pub(crate) fn stream_to(
        &self,
        wanted: &[[u8; 32]],
        mut send: impl FnMut(Vec<u8>) -> Result<(), Failure>,
    ) -> Result<(), Failure> {
        let mut buf = vec![0u8; CHUNK];
        for digest in wanted {
            let blob = self.blobs.get(digest).ok_or_else(|| {
                Failure::damaged(format!(
                    "the host asked for an asset blob {} not present in this bundle",
                    hex::encode(digest)
                ))
            })?;
            let (path, expected_len) = match blob {
                Blob::Library(bytes) => {
                    for chunk in bytes.chunks(CHUNK) {
                        send(chunk.to_vec())?;
                    }
                    continue;
                }
                Blob::Local(path, len) => (path, len),
            };
            let mut file = File::open(path).map_err(Failure::io)?;
            let mut hasher = Sha256::new();
            let mut sent: u64 = 0;
            loop {
                let n = file.read(&mut buf).map_err(Failure::io)?;
                if n == 0 {
                    break;
                }
                sent += n as u64;
                if sent > *expected_len {
                    return Err(Failure::input(
                        "assets",
                        format!("asset file {} grew during upload", path.display()),
                    ));
                }
                hasher.update(&buf[..n]);
                send(buf[..n].to_vec())?;
            }
            let actual: [u8; 32] = hasher.finalize().into();
            if sent != *expected_len || actual != *digest {
                return Err(Failure::input(
                    "assets",
                    format!("asset file {} changed during upload", path.display()),
                ));
            }
        }
        Ok(())
    }
}

#[derive(Default)]
struct Capture {
    files: Vec<AssetFile>,
    blobs: HashMap<[u8; 32], Blob>,
    paths: PathTree,
    total_bytes: u64,
}

impl Capture {
    fn charge(&mut self, n: usize) -> Result<(), Failure> {
        let amount = u128::from(self.total_bytes) + n as u128;
        if amount > u128::from(MAX_ASSET_BYTES) {
            return Err(Failure::budget(
                "assets",
                format!(
                    "asset bundle exceeds maximum size ({MAX_ASSET_BYTES} bytes). Stage fewer files or smaller files"
                ),
                None,
                amount,
                MAX_ASSET_BYTES,
                "bytes",
            ));
        }
        self.total_bytes = amount as u64;
        Ok(())
    }

    fn add(
        &mut self,
        path: String,
        digest: [u8; 32],
        len: u64,
        blob: impl FnOnce() -> Blob,
    ) -> Result<(), Failure> {
        if self.files.len() >= MAX_ASSET_FILES {
            return Err(Failure::budget(
                "assets",
                format!(
                    "asset bundle exceeds maximum file count ({MAX_ASSET_FILES}). Stage fewer files"
                ),
                None,
                self.files.len() as u128 + 1,
                MAX_ASSET_FILES as u64,
                "files",
            ));
        }
        self.paths
            .insert(&path)
            .map_err(|e| Failure::input("assets", e))?;
        if len > 0 {
            self.blobs.entry(digest).or_insert_with(blob);
        }
        self.files.push(AssetFile {
            path,
            digest: digest.to_vec(),
            len,
        });
        Ok(())
    }

    fn walk_dir(&mut self, dir: &Path, prefix: &str) -> Result<(), Failure> {
        let mut entries = Vec::new();
        for entry in fs::read_dir(dir)
            .map_err(|e| Failure::input("assets", format!("{}: {e}", dir.display())))?
        {
            let entry = entry.map_err(Failure::io)?;
            entries.push(entry);
        }
        entries.sort_by_key(|e| e.file_name());

        for entry in entries {
            let name = entry.file_name().into_string().map_err(|raw| {
                Failure::input(
                    "assets",
                    format!("asset path {} is not valid UTF-8", raw.display()),
                )
            })?;
            if name.is_empty()
                || name == "."
                || name == ".."
                || name.contains('/')
                || name.contains('\\')
                || name.contains('\0')
            {
                return Err(Failure::input(
                    "assets",
                    format!("invalid asset path component `{name}`"),
                ));
            }
            // Preserve dotfiles and dotdirs (e.g. `.svelte-kit`, `.well-known`)!
            let rel = format!("{prefix}/{name}");
            let kind = entry.file_type().map_err(Failure::io)?;
            if kind.is_symlink() {
                return Err(Failure::input(
                    "assets",
                    format!("asset `{rel}` must not be a symbolic link"),
                ));
            }
            if kind.is_dir() {
                self.walk_dir(&entry.path(), &rel)?;
            } else if kind.is_file() {
                let path = entry.path();
                let mut file = File::open(&path).map_err(Failure::io)?;
                let mut hasher = Sha256::new();
                let mut len: u64 = 0;
                let mut buf = [0u8; 65_536];
                loop {
                    let n = file.read(&mut buf).map_err(Failure::io)?;
                    if n == 0 {
                        break;
                    }
                    len += n as u64;
                    self.charge(n)?;
                    hasher.update(&buf[..n]);
                }
                self.add(rel, hasher.finalize().into(), len, || {
                    Blob::Local(path, len)
                })?;
            } else {
                return Err(Failure::input(
                    "assets",
                    format!("asset `{rel}` is not a regular file or directory"),
                ));
            }
        }
        Ok(())
    }
}
