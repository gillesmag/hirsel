use super::*;
use hirsel_core_ids::ContentHash;
use hirsel_pkg::package_content::Sha256Writer;
use std::io::{Seek, SeekFrom};
use std::os::unix::fs::PermissionsExt;

impl Packs {
    /// Stage a whole generation before publishing it. Split the sorted keys
    /// into bounded packs so a writer's insertion order cannot set pack boundaries.
    pub(super) fn commit_product(&mut self) -> io::Result<()> {
        let limit = max_pack_bytes()?;
        let tmp = self.root.join(TMP);
        make_dir(&tmp)?;
        let staged = tempfile::tempdir_in(&tmp)?;
        let mut entries: Vec<_> = self
            .pending
            .iter()
            .map(|(&key, entry)| put(key, Entry::Pending(entry.bytes.clone()), None))
            .collect();
        entries.sort_unstable_by_key(|entry| (entry.name, entry.kind, entry.origin));

        let mut size = hpack::Size::default();
        let mut batch = Vec::new();
        for entry in entries {
            let len = entry.bytes.len();
            if !size.try_add(len, entry.origin, None, limit.min(HOLD)) {
                if !batch.is_empty() {
                    self.stage_product_pack(staged.path(), std::mem::take(&mut batch))?;
                }
                size = hpack::Size::default();
                if !size.try_add(len, entry.origin, None, limit) {
                    return Err(io::Error::new(
                        io::ErrorKind::FileTooLarge,
                        "product pack entry exceeds the process file size limit",
                    ));
                }
            }
            batch.push(entry);
        }
        self.stage_product_pack(staged.path(), batch)?;

        // Writers stage independently. The directory lock assigns commit order
        // and keeps the rename atomic for readers of several packs.
        let root = File::open(&self.root)?;
        root.lock()?;
        let generation = match self.generations()?.last() {
            Some(last) => last
                .checked_add(1)
                .ok_or_else(|| io::Error::other("product generation overflow"))?,
            None => 0,
        };
        fs::rename(staged.path(), self.generation(generation))?;
        self.pending.clear();
        self.listed = false;
        Ok(())
    }

    fn stage_product_pack(&self, dir: &Path, entries: Vec<Put<Entry>>) -> io::Result<()> {
        let mut staged = tempfile::Builder::new()
            .permissions(fs::Permissions::from_mode(0o666))
            .tempfile_in(dir)?;
        hpack::write(staged.as_file_mut(), &self.key, entries)?;
        staged.seek(SeekFrom::Start(0))?;
        let mut digest = Sha256Writer::default();
        io::copy(staged.as_file_mut(), &mut digest)?;
        let name = ContentHash(digest.finish());
        staged
            .persist(dir.join(format!("{name}{SUFFIX}")))
            .map_err(|error| error.error)?;
        Ok(())
    }
}
