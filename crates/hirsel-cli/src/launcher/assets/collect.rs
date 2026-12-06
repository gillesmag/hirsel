//! Collecting the generations and blobs nothing keeps (docs/spec/launch.md "Collect"; see
//! [`super`]).
use super::AssetStager;
use super::generation::{blobs_of, remove_generation, remove_tree_checked};
use hirsel_core_ids::hex;
use std::collections::BTreeSet;
use std::fs;
use std::io;
use std::path::Path;

impl AssetStager {
    /// The host holds the collection fence: every generation staged before now reached it
    /// as `AssetsStaged` before `Fenced`, so its root set names those a row still serves.
    pub(crate) fn fence(&mut self) {
        self.fresh.clear();
    }

    /// Remove every generation neither `keep` nor a staging since the fence names, every
    /// blob neither a kept generation nor a pending staging names, and every stage and
    /// blob temporary no pending staging writes. Answers how many entries it removed.
    ///
    /// A name this launcher never writes is left where it is.
    pub(crate) fn collect(&mut self, keep: &BTreeSet<[u8; 32]>) -> io::Result<u64> {
        let mut removed = 0;
        let mut blobs: BTreeSet<[u8; 32]> = self
            .pending
            .values()
            .flat_map(|stage| stage.files.iter().map(|(_, digest, _)| *digest))
            .collect();
        for (name, path) in entries(&self.generations_dir)? {
            if name.starts_with(".stage-") {
                // A stage lives within one staging call on this loop: any here was left by a
                // launcher that stopped in one.
                remove_tree_checked(&path)?;
                removed += 1;
                continue;
            }
            let Some(digest) = digest_named(&name) else {
                continue;
            };
            if keep.contains(&digest) || self.fresh.contains(&digest) {
                // A kept generation whose manifest is unreadable keeps no blobs: they are
                // only a fetch cache, and its tree holds its own copies.
                blobs.extend(blobs_of(&path, &digest).unwrap_or_default());
                continue;
            }
            remove_generation(&self.generations_dir, &name)?;
            removed += 1;
        }
        let writing: BTreeSet<&Path> = self
            .pending
            .values()
            .filter_map(|stage| stage.active.as_ref())
            .map(|active| active.tmp_path.as_path())
            .collect();
        for (name, path) in entries(&self.blobs_dir)? {
            let kept = if name.starts_with(".part-") {
                writing.contains(path.as_path())
            } else if let Some(digest) = digest_named(&name) {
                blobs.contains(&digest)
            } else {
                true
            };
            if !kept {
                match fs::remove_file(&path) {
                    Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
                    _ => removed += 1,
                }
            }
        }
        Ok(removed)
    }
}

/// The UTF-8 names and paths in `dir`; a directory not yet made holds none.
fn entries(dir: &Path) -> io::Result<Vec<(String, std::path::PathBuf)>> {
    let read = match fs::read_dir(dir) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        read => read?,
    };
    let mut out = Vec::new();
    for entry in read {
        let entry = entry?;
        if let Ok(name) = entry.file_name().into_string() {
            out.push((name, entry.path()));
        }
    }
    Ok(out)
}

/// The digest a generation or blob name spells in lowercase hex.
fn digest_named(name: &str) -> Option<[u8; 32]> {
    let bytes = hex::decode(name)?;
    (hex::encode(&bytes) == name)
        .then(|| bytes.try_into().ok())
        .flatten()
}
