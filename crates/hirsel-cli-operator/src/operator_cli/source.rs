//! `--source DIR`: a deploy or registration that sends a source tree by content (launch.md
//! "Source by content").
use super::{Approvals, Error, Upload, approvals, parse_root};
use crate::operator::Input;
use hirsel_core_driver::code_admission::read_stored_recipe;
use hirsel_core_driver::code_store::CodeStore;
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

/// A source tree a deploy or registration sends by content (launch.md "Source by
/// content"): the manifest goes in the Begin or Register, and each blob the host asks for
/// by its SHA-256 follows as Data.
pub(super) struct Source {
    pub(super) lock: hirsel_pkg::package_lock::Rows,
    pub(super) package: String,
    root_manifest: Option<[u8; 32]>,
    pub(super) manifest_digest: Option<[u8; 32]>,
    blobs: std::collections::HashMap<[u8; 32], Vec<u8>>,
}

impl Source {
    /// The tree under `dir`: every regular file, by its `/`-joined path, except those under
    /// a component that starts with `.`; a symbolic link or any other kind of file refuses.
    fn read(
        dir: &Path,
        package: &str,
        grants: Vec<String>,
        source_bytes: u64,
        manifest_bytes: u64,
    ) -> Result<(Self, Vec<u8>), Error> {
        let (dirs, grants): (Vec<_>, Vec<_>) =
            grants.into_iter().partition(|g| g.starts_with("Dir="));
        let mut tree = crate::launcher::admit::Tree::default();
        tree.dirs = dirs.into_iter().map(|v| v[4..].to_owned()).collect();
        tree.package = package.to_owned();
        tree.grants = grants;
        let mut room = manifest_bytes
            .checked_sub(tree.manifest().len() as u64)
            .ok_or("--source exceeds host.operator.manifest_bytes")?;
        let mut remaining = source_bytes;
        walk(dir, "", &mut tree.files, &mut remaining, &mut room)?;
        tree.files.sort_by(|a, b| a.0.cmp(&b.0));
        let manifest = tree.manifest();
        let manifest_path = if package == "." {
            "hirsel.hcfg".to_owned()
        } else {
            format!("{package}/hirsel.hcfg")
        };
        let manifest_digest = tree
            .files
            .iter()
            .find(|(path, _)| path == &manifest_path)
            .map(|(_, bytes)| Sha256::digest(bytes).into());
        let lock = match tree.files.iter().find(|(path, _)| path == "hirsel.lock") {
            Some((_, bytes)) => hirsel_pkg::package_lock::parse_rows(bytes)
                .map_err(|error| format!("source contains an invalid hirsel.lock: {error}"))?,
            None => Default::default(),
        };
        let root_manifest = tree
            .files
            .iter()
            .find(|(path, _)| path == "hirsel.hcfg")
            .map(|(_, bytes)| Sha256::digest(bytes).into());
        let blobs = tree
            .files
            .into_iter()
            .map(|(_, bytes)| (Sha256::digest(&bytes).into(), bytes))
            .collect();
        Ok((
            Self {
                blobs,
                lock,
                package: tree.package,
                root_manifest,
                manifest_digest,
            },
            manifest,
        ))
    }

    /// Only the root manifest in this exact upload can supply inherited bindings.
    pub(super) fn workspace(
        &self,
    ) -> Result<Option<hirsel_pkg::package_manifest::Manifest>, String> {
        if self.package == "." {
            return Ok(None);
        }
        let digest = self
            .root_manifest
            .ok_or("source is missing workspace hirsel.hcfg")?;
        let root = hirsel_pkg::package_manifest::Manifest::parse(
            &self.blobs[&digest],
            Path::new("hirsel.hcfg"),
        )?;
        if !root
            .workspace
            .as_ref()
            .is_some_and(|w| w.members.contains(&self.package))
        {
            return Err(format!(
                "{} is not a member of the captured workspace",
                self.package
            ));
        }
        Ok(Some(root))
    }

    /// The blobs a `Need` named, in its order, as one byte stream.
    pub(super) fn stream(&self, wanted: &[[u8; 32]]) -> Result<Vec<u8>, Error> {
        let mut out = Vec::new();
        for digest in wanted {
            let blob = self.blobs.get(digest).ok_or_else(|| {
                format!(
                    "the host asked for a blob {} the source does not hold",
                    hirsel_core_ids::hex::encode(digest)
                )
            })?;
            out.extend_from_slice(blob);
        }
        Ok(out)
    }
}

fn walk(
    dir: &Path,
    prefix: &str,
    files: &mut Vec<(String, Vec<u8>)>,
    remaining: &mut u64,
    manifest_room: &mut u64,
) -> Result<(), Error> {
    for entry in std::fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))? {
        let entry = entry?;
        let name = entry
            .file_name()
            .into_string()
            .map_err(|name| format!("--source: {} is not a UTF-8 name", name.display()))?;
        if name.starts_with('.') {
            continue;
        }
        let path = if prefix.is_empty() {
            name
        } else {
            format!("{prefix}/{name}")
        };
        let kind = entry.file_type()?;
        if kind.is_dir() {
            walk(&entry.path(), &path, files, remaining, manifest_room)?;
        } else if kind.is_file() {
            use std::io::Read as _;
            // Path and digest each carry a u32 length. The digest is 32 bytes and the file length is a u64.
            *manifest_room = manifest_room
                .checked_sub(48 + path.len() as u64)
                .ok_or("--source exceeds host.operator.manifest_bytes")?;
            let mut file = std::fs::File::open(entry.path())?;
            let len = file.metadata()?.len();
            *remaining = remaining
                .checked_sub(len)
                .ok_or("--source exceeds host.operator.source_bytes")?;
            let mut bytes = Vec::new();
            bytes.try_reserve_exact(len as usize)?;
            bytes.resize(len as usize, 0);
            file.read_exact(&mut bytes)?;
            if file.read(&mut [0])? != 0 {
                return Err(format!("--source: {path} grew while reading").into());
            }
            files.push((path, bytes));
        } else {
            return Err(format!("--source: {path} is not a regular file or directory").into());
        }
    }
    Ok(())
}

pub(super) type Submission = (Input, Option<Upload>, Option<Source>, Approvals);

/// What a deploy or registration submits: with `--source DIR`, the tree's manifest, every
/// `--grant` as the tree's grant and its Foreign and Exec ones also as approvals; otherwise
/// the attested recipe R from `--code-store`, whose `--grant`s are approvals only.
pub(super) fn submission(
    source: Option<PathBuf>,
    positional: Option<&str>,
    code: Option<CodeStore>,
    lines: &[String],
    bounds: &crate::operator::Bounds,
    saved_digest: Option<&str>,
) -> Result<Submission, Error> {
    let mut grants = hirsel_pkg::package_dir::Grants::default();
    if source.is_some() && code.is_some() {
        return Err("--source sends the tree itself and takes no --code-store".into());
    }
    for line in lines {
        if line.starts_with("Foreign=") || line.starts_with("Exec=") {
            grants.grant(line)?;
        }
    }
    let Some(dir) = source else {
        let root = parse_root(positional.ok_or("expected a recipe hash")?)?;
        let store = code.ok_or("requires --code-store DIR")?;
        let limits = bounds.admission()?;
        let recipe = read_stored_recipe(&store, root, &limits)?;
        let input = Input::Attested(root.0.to_vec());
        let upload = Upload {
            store,
            root,
            recipe,
            limits,
        };
        return Ok((input, Some(upload), None, approvals(grants)));
    };
    // A receipt reopens the original input. Its digest binds the files and grants;
    // the host decides whether this request was durably admitted before a policy change.
    let (content_limit, manifest_limit) = if saved_digest.is_some() {
        let frame = crate::operator::MAX_FRAME as u64;
        (frame, frame)
    } else {
        (bounds.source_bytes, bounds.manifest_bytes)
    };
    let (source, manifest) = Source::read(
        &dir,
        positional.unwrap_or("."),
        Vec::new(),
        content_limit,
        manifest_limit,
    )?;
    let input = Input::Source(manifest);
    if saved_digest.is_some_and(|saved| super::receipt::digest(&input) != saved) {
        return Err("local input differs from the recorded request".into());
    }
    Ok((input, None, Some(source), approvals(grants)))
}
