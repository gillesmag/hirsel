//! Collecting the generations and blobs nothing keeps (docs/spec/launch.md "Collect"; see
//! [`super`]).
use super::AssetStager;
use super::generation::{blobs_of, open_dir, remove_generation};
use crate::launcher::group_dir::remove_entry;
use hirsel_core_ids::hex;
use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::io;
use std::os::fd::{AsFd, OwnedFd};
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
    /// `checkpoint` runs once per entry, so the control session can answer a Bind
    /// between deletions.
    ///
    /// A name this launcher never writes is left where it is; any entry under a name it does
    /// write that nothing keeps goes, whatever kind it is. Every delete is relative to the
    /// open `generations/` or `blobs/` directory and follows no link.
    pub(crate) fn collect(
        &mut self,
        keep: &BTreeSet<[u8; 32]>,
        checkpoint: &mut dyn FnMut(),
    ) -> io::Result<u64> {
        let mut removed = 0;
        let mut blobs: BTreeSet<[u8; 32]> = self
            .pending
            .values()
            .flat_map(|stage| stage.files.iter().map(|(_, digest, _)| *digest))
            .collect();
        if let Some(generations) = opened(&self.generations_dir)? {
            for name in entries(&generations)? {
                checkpoint();
                if name.starts_with(".stage-") {
                    // A stage lives within one staging call on this loop: any here was left
                    // by a launcher that stopped in one.
                    remove_entry(generations.as_fd(), OsStr::new(&name))?;
                    removed += 1;
                    continue;
                }
                let Some(digest) = digest_named(&name) else {
                    continue;
                };
                if keep.contains(&digest) || self.fresh.contains(&digest) {
                    // A kept generation whose manifest is unreadable keeps no blobs: they are
                    // only a fetch cache, and its tree holds its own copies.
                    let path = self.generations_dir.join(&name);
                    blobs.extend(blobs_of(&path, &digest).unwrap_or_default());
                    continue;
                }
                remove_generation(&self.generations_dir, generations.as_fd(), &name)?;
                removed += 1;
            }
        }
        let writing: BTreeSet<&Path> = self
            .pending
            .values()
            .filter_map(|stage| stage.active.as_ref())
            .map(|active| active.tmp_path.as_path())
            .collect();
        if let Some(blob_dir) = opened(&self.blobs_dir)? {
            for name in entries(&blob_dir)? {
                checkpoint();
                let kept = if name.starts_with(".part-") {
                    writing.contains(self.blobs_dir.join(&name).as_path())
                } else if let Some(digest) = digest_named(&name) {
                    blobs.contains(&digest)
                } else {
                    true
                };
                if !kept {
                    remove_entry(blob_dir.as_fd(), OsStr::new(&name))?;
                    removed += 1;
                }
            }
        }
        Ok(removed)
    }
}

/// The directory at `path`, open; one not yet made is `None`.
fn opened(path: &Path) -> io::Result<Option<OwnedFd>> {
    match open_dir(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        dir => dir.map(Some),
    }
}

/// The UTF-8 names in the open directory `dir`.
fn entries(dir: &OwnedFd) -> io::Result<Vec<String>> {
    let mut out = Vec::new();
    for entry in rustix::fs::Dir::read_from(dir)? {
        let entry = entry?;
        if let Ok(name) = entry.file_name().to_str()
            && name != "."
            && name != ".."
        {
            out.push(name.to_owned());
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
