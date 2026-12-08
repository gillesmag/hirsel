use super::*;
use hirsel_core_ids::ContentHash;
use hirsel_core_ids::sha256::Sha256Writer;
use std::io::{Seek, SeekFrom};
use std::os::unix::fs::PermissionsExt;

impl Packs {
    /// Stage a whole generation before publishing it. Split the sorted keys
    /// into bounded packs so a writer's insertion order cannot set pack boundaries.
    pub(in crate::store) fn commit_product(
        &mut self,
        index: impl Fn(Name) -> bool,
    ) -> io::Result<()> {
        assert!(self.capacity.is_none());
        if self.pending.is_empty() {
            return Ok(());
        }
        let limit = max_pack_bytes()?;
        let tmp = self.root.join(TMP);
        make_dir(&tmp)?;
        let (staged, _staged_lock) = Self::locked_staging_dir(&tmp)?;
        Self::sweep_product_tmp(&self.root)?;
        let mut groups = [Vec::new(), Vec::new()];
        for (&key, entry) in &self.pending {
            groups[usize::from(index(key.0))].push(put(
                key,
                Entry::Pending(entry.bytes.clone()),
                None,
            ));
        }
        for entries in groups {
            self.stage_product_group(staged.path(), entries, limit)?;
        }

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
        #[expect(
            clippy::disallowed_methods,
            reason = "cache pack: readers check each entry's checksum, so a torn pack is a miss"
        )]
        fs::rename(staged.path(), self.generation(generation))?;
        drop(_staged_lock);
        self.pending.clear();
        self.listed = false;
        Ok(())
    }

    fn stage_product_group(
        &self,
        dir: &Path,
        mut entries: Vec<Put<Entry>>,
        limit: u64,
    ) -> io::Result<()> {
        entries.sort_unstable_by_key(|entry| (entry.name, entry.kind, entry.origin));
        let mut size = hpack::Size::default();
        let mut batch = Vec::new();
        for entry in entries {
            let len = entry.bytes.len();
            if !size.try_add(len, entry.origin, None, limit.min(HOLD)) {
                if !batch.is_empty() {
                    self.stage_product_pack(dir, std::mem::take(&mut batch))?;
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
        if !batch.is_empty() {
            self.stage_product_pack(dir, batch)?;
        }
        Ok(())
    }

    /// Create a staging directory under `tmp` and take a non-blocking exclusive
    /// flock on it, retrying if a concurrent sweep removed it before the lock.
    fn locked_staging_dir(tmp: &Path) -> io::Result<(tempfile::TempDir, File)> {
        loop {
            let staged = tempfile::tempdir_in(tmp)?;
            let file = match File::open(staged.path()) {
                Ok(file) => file,
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                Err(error) => return Err(error),
            };
            if !super::super::lock(&file, libc::LOCK_EX | libc::LOCK_NB)? {
                continue;
            }
            if super::super::still_named(staged.path(), &file)? {
                return Ok((staged, file));
            }
        }
    }

    /// Remove abandoned staging entries under `<packs_root>/tmp` that no live
    /// writer holds exclusively locked.
    pub(crate) fn sweep_product_tmp(packs_root: &Path) -> io::Result<()> {
        let tmp = packs_root.join(TMP);
        let entries = match fs::read_dir(&tmp) {
            Ok(entries) => entries,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error),
        };
        for entry in entries {
            let path = entry?.path();
            let Ok(file) = File::open(&path) else {
                continue;
            };
            if !super::super::lock(&file, libc::LOCK_EX | libc::LOCK_NB)?
                || !super::super::still_named(&path, &file)?
            {
                continue;
            }
            let removed = if file.metadata()?.is_dir() {
                fs::remove_dir_all(&path)
            } else {
                fs::remove_file(&path)
            };
            match removed {
                Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
                _ => {}
            }
        }
        Ok(())
    }

    fn stage_product_pack(&self, dir: &Path, entries: Vec<Put<Entry>>) -> io::Result<()> {
        let mut staged = tempfile::Builder::new()
            .permissions(fs::Permissions::from_mode(0o666))
            .tempfile_in(dir)?;
        super::super::commit_work::write_pack(staged.as_file_mut(), &self.key, entries)?;
        staged.seek(SeekFrom::Start(0))?;
        let mut digest = Sha256Writer::default();
        io::copy(staged.as_file_mut(), &mut digest)?;
        let name = ContentHash(digest.finish());
        #[expect(
            clippy::disallowed_methods,
            reason = "cache pack: readers check each entry's checksum, so a torn pack is a miss"
        )]
        staged
            .persist(dir.join(format!("{name}{SUFFIX}")))
            .map_err(|error| error.error)?;
        Ok(())
    }

    /// Publish an immutable file as a single entry without copying it onto the heap.
    pub(crate) fn put_file(&mut self, name: Name, origin: [u8; 32], path: &Path) -> io::Result<()> {
        let file = File::open(path)?;
        let len = usize::try_from(file.metadata()?.len()).map_err(|_| {
            io::Error::new(io::ErrorKind::InvalidInput, "a pack entry is at most usize")
        })?;
        if len > 0
            && let Some(capacity) = self.capacity
        {
            let limit = max_pack_bytes()?;
            let size = hpack::Size::single(len, &origin);
            if size <= limit {
                let keyed = (name, origin);
                if self.pending.contains_key(&keyed) {
                    self.commit()?;
                }
                let bytes = hpack::Bytes::map_file(&file, len)?;
                self.uncached.remove(&keyed);
                self.forward.remove(&keyed);
                self.listed = false;
                let (active, written_bytes) =
                    self.publish_pack(vec![put(keyed, Entry::Packed(bytes), None)])?;
                if self.allocated(active)? >= capacity / 2 {
                    self.flip(active)?;
                } else {
                    self.merge(active, limit, capacity)?;
                }
                self.account_pack(written_bytes)?;
                return Ok(());
            }
        }
        self.put(name, origin, Arc::from(fs::read(path)?))
    }
}
