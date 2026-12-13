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
    pub fn fence(&mut self) {
        self.fresh.clear();
    }

    pub fn collect(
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
                    remove_entry(generations.as_fd(), OsStr::new(&name))?;
                    removed += 1;
                    continue;
                }
                let Some(digest) = digest_named(&name) else {
                    continue;
                };
                if keep.contains(&digest) || self.fresh.contains(&digest) {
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

fn opened(path: &Path) -> io::Result<Option<OwnedFd>> {
    match open_dir(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        dir => dir.map(Some),
    }
}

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

fn digest_named(name: &str) -> Option<[u8; 32]> {
    let bytes = hex::decode(name)?;
    (hex::encode(&bytes) == name)
        .then(|| bytes.try_into().ok())
        .flatten()
}
