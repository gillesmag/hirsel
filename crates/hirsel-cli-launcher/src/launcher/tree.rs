use super::super::session::{Failure, Reader, Wire, Writer};
use std::collections::BTreeSet;
use std::io;
use std::path::Path;

#[derive(Clone, Copy)]
pub(in crate::launcher) struct TreeLimits {
    content: u64,
    encoded: u64,
}

impl From<crate::launch_settings::HostPolicy> for TreeLimits {
    fn from(policy: crate::launch_settings::HostPolicy) -> Self {
        Self {
            content: policy.source_bytes,
            encoded: policy.source_bytes + policy.manifest_bytes,
        }
    }
}

impl TreeLimits {
    pub(in crate::launcher) fn admitted() -> Self {
        let frame = super::protocol::MAX_FRAME as u64;
        Self {
            content: frame,
            encoded: frame,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Tree {
    pub package: String,
    pub grants: Vec<String>,
    pub dirs: Vec<String>,
    pub files: Vec<(String, Vec<u8>)>,
    pub(crate) required_entries: Vec<(u32, Vec<u8>)>,
}

impl Tree {
    pub(super) fn source_package(&self) -> Option<hirsel_pkg::package_manifest::Package> {
        let package = Path::new(&self.package);
        let manifest = package
            .strip_prefix(".")
            .unwrap_or(package)
            .join(hirsel_pkg::package_dir::MANIFEST);
        self.files
            .iter()
            .find(|(name, _)| Path::new(name) == manifest)
            .and_then(|(_, bytes)| {
                hirsel_pkg::package_manifest::Manifest::parse(bytes, &manifest).ok()
            })
            .and_then(|manifest| manifest.package)
    }

    pub(super) fn check_lengths(bytes: &[u8], source_bytes: u64) -> io::Result<()> {
        let mut r = Reader::new(bytes);
        r.slice()?;
        for _ in 0..2 {
            for _ in 0..r.count(4)? {
                r.slice()?;
            }
        }
        let mut remaining = source_bytes;
        let files = r.count(8)?;
        if files > TREE_FILES {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "too many files"));
        }
        for _ in 0..files {
            r.slice()?;
            let size = r.slice()?.len() as u64;
            remaining = remaining.checked_sub(size).ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    "its files are over the content limit",
                )
            })?;
        }
        for _ in 0..r.count(8)? {
            r.u32()?;
            r.slice()?;
        }
        if !r.finished() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "trailing tree bytes",
            ));
        }
        Ok(())
    }

    pub fn manifest(&self) -> Vec<u8> {
        use sha2::Digest as _;
        let mut w = Writer::default();
        w.bytes(self.package.as_bytes());
        w.strings(&self.grants);
        w.strings(&self.dirs);
        w.len(self.required_entries.len());
        for (kind, key) in &self.required_entries {
            w.u32(*kind);
            w.bytes(key);
        }
        w.len(self.files.len());
        for (path, bytes) in &self.files {
            w.bytes(path.as_bytes());
            w.bytes(&sha2::Sha256::digest(bytes));
            w.u64(bytes.len() as u64);
        }
        w.0
    }
}

const LOCK_FILE: &str = "hirsel.lock";

pub(in crate::launcher) fn lock_roots_allowed(
    tree: &Tree,
    packages: &[[u8; 32]],
) -> Result<(), Failure> {
    let Some((_, lock)) = tree.files.iter().find(|(path, _)| path == LOCK_FILE) else {
        return Ok(());
    };
    let pinned = hirsel_pkg::package_lock::pinned_roots(lock).map_err(Failure::Invalid)?;
    match pinned
        .iter()
        .find(|(_, root, _)| !packages.contains(&root.0))
    {
        None => Ok(()),
        Some((id, root, source)) => Err(Failure::Invalid(format!(
            "{id} {root} is not one of the group's package roots, and {} does not fetch (source {source})",
            hirsel_pkg::package_lock::FROZEN_FLAG
        ))),
    }
}

impl Wire for Tree {
    fn put(&self, w: &mut Writer) {
        w.bytes(self.package.as_bytes());
        w.strings(&self.grants);
        w.strings(&self.dirs);
        w.len(self.files.len());
        for (path, bytes) in &self.files {
            w.bytes(path.as_bytes());
            w.bytes(bytes);
        }
        w.len(self.required_entries.len());
        for (kind, key) in &self.required_entries {
            w.u32(*kind);
            w.bytes(key);
        }
    }
    fn get(r: &mut Reader<'_>) -> io::Result<Self> {
        let package = r.string()?;
        let grants = r.strings()?;
        let dirs = r.strings()?;
        let files = (0..r.count(8)?)
            .map(|_| Ok((r.string()?, r.bytes()?)))
            .collect::<io::Result<_>>()?;
        let required_entries = (0..r.count(8)?)
            .map(|_| Ok((r.u32()?, r.bytes()?)))
            .collect::<io::Result<_>>()?;
        Ok(Self {
            package,
            grants,
            dirs,
            files,
            required_entries,
        })
    }
}

const TREE_FILES: usize = 65_536;

pub(in crate::launcher) fn tree(bytes: &[u8], limits: TreeLimits) -> Result<Tree, Failure> {
    let invalid = |why: &str| Failure::Invalid(format!("source tree: {why}"));
    if bytes.len() as u64 > limits.encoded {
        return Err(invalid("over its byte limit"));
    }
    Tree::check_lengths(bytes, limits.content).map_err(|e| invalid(&e.to_string()))?;
    let tree = Tree::decode(bytes).map_err(|_| invalid("malformed"))?;
    let plain = |path: &str| {
        !path.is_empty()
            && path
                .split('/')
                .all(|c| !c.is_empty() && c != "." && c != ".." && !c.contains('\0'))
    };
    if tree.package.starts_with('-') || tree.package != "." && !plain(&tree.package) {
        return Err(invalid(
            "the package directory is not a plain relative path",
        ));
    }
    let mut paths = BTreeSet::new();
    for (path, _) in &tree.files {
        if !plain(path) {
            return Err(invalid("a file path is not a plain relative path"));
        }
        if !paths.insert(path.as_str()) {
            return Err(invalid("a file path repeats"));
        }
    }
    let mut earlier: Option<&str> = None;
    for path in &paths {
        if earlier.is_some_and(|e| path.strip_prefix(e).is_some_and(|r| r.starts_with('/'))) {
            return Err(invalid("a file path is also a directory"));
        }
        earlier = Some(path);
    }
    Ok(tree)
}
