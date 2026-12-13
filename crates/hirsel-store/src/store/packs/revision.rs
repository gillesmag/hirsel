use super::super::hpack::{self, Pack, Put};
#[cfg(any(test, feature = "native-test-fixtures"))]
use super::TMP;
use super::{Entry, Keyed, Listed, MERGE, Name, Packs, present, put, stamp, tier};
use rustc_hash::FxHashMap;
use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::sync::Arc;
use std::time::SystemTime;

pub(super) const REV: &str = "rev";

pub(super) enum QueuedWrite {
    New {
        key: Keyed,
        bytes: Arc<[u8]>,
        mutable: bool,
        revision: Option<u64>,
    },
    Carry {
        key: Keyed,
        bytes: hpack::Bytes,
        revision: Option<u64>,
    },
}

impl QueuedWrite {
    pub(super) fn key(&self) -> Keyed {
        match self {
            Self::New { key, .. } | Self::Carry { key, .. } => *key,
        }
    }

    pub(super) fn stored_len(&self) -> usize {
        match self {
            Self::New {
                bytes,
                mutable,
                revision,
                ..
            } => {
                bytes.len()
                    + if *mutable || revision.is_some() {
                        hpack::REVISION_BYTES
                    } else {
                        0
                    }
            }
            Self::Carry {
                bytes, revision, ..
            } => {
                bytes.len()
                    + if revision.is_some() {
                        hpack::REVISION_BYTES
                    } else {
                        0
                    }
            }
        }
    }

    pub(super) fn into_put(self) -> Put<Entry> {
        match self {
            Self::New {
                key,
                bytes,
                revision,
                ..
            } => put(key, Entry::Pending(bytes), revision),
            Self::Carry {
                key,
                bytes,
                revision,
            } => put(key, Entry::Packed(bytes), revision),
        }
    }
}

enum PackRef<'a> {
    Borrowed(&'a Pack),
    Owned(Pack),
}

impl PackRef<'_> {
    fn as_ref(&self) -> &Pack {
        match self {
            Self::Borrowed(pack) => pack,
            Self::Owned(pack) => pack,
        }
    }
}

#[derive(Clone, Copy)]
struct CarryRevision {
    expected: u64,
    found: bool,
    invalid: bool,
}

impl CarryRevision {
    fn observe(&mut self, pack: &Pack, row: usize, active: bool) {
        if !self.invalid
            && let Some((Some(revision), _)) = pack.entry_revised(row)
        {
            self.invalid = active || revision > self.expected;
            self.found |= revision == self.expected;
        }
    }
}

pub(super) fn find_in_packs(
    packs: &[Listed],
    name: Name,
    origin: [u8; 32],
) -> Option<(Option<u64>, u64, hpack::Bytes)> {
    let mut iter = packs.iter();
    let first = iter.find_map(|listed| {
        let (revision, bytes) = listed.get_revised(name, origin)?;
        Some((revision, listed.generation, bytes))
    })?;
    let (Some(mut best_rev), mut best_gen, mut best_bytes) = first else {
        return Some(first);
    };
    for listed in iter {
        if !listed.pack.has_revised() {
            continue;
        }
        if let Some((Some(rev), bytes)) = listed.get_revised(name, origin)
            && rev > best_rev
        {
            best_rev = rev;
            best_gen = listed.generation;
            best_bytes = bytes;
        }
    }
    Some((Some(best_rev), best_gen, best_bytes))
}

impl Packs {
    pub(super) fn lock_revision(&self) -> io::Result<File> {
        let path = self.root.join(REV);
        let file = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .mode(0o600)
            .open(&path)?;
        file.lock()?;
        Ok(file)
    }

    pub(super) fn next_revision(&self, file: &mut File) -> io::Result<u64> {
        file.seek(SeekFrom::Start(0))?;
        let mut buf = [0u8; 16];
        let mut read = 0;
        while read < buf.len() {
            let n = file.read(&mut buf[read..])?;
            if n == 0 {
                break;
            }
            read += n;
        }
        let current = if read == buf.len() {
            let rev = u64::from_le_bytes(buf[..8].try_into().unwrap());
            let check = u64::from_le_bytes(buf[8..16].try_into().unwrap());
            if rev > 0 && hpack::xxh3(&buf[..8]) == check {
                Some(rev)
            } else {
                None
            }
        } else {
            None
        };
        let base = match current {
            Some(rev) => rev,
            None => self.scan_max_revision()?,
        };
        let next = base
            .checked_add(1)
            .ok_or_else(|| io::Error::other("write revision overflow"))?;
        let rev_bytes = next.to_le_bytes();
        let check_bytes = hpack::xxh3(&rev_bytes).to_le_bytes();
        buf[..8].copy_from_slice(&rev_bytes);
        buf[8..16].copy_from_slice(&check_bytes);
        file.seek(SeekFrom::Start(0))?;
        file.write_all(&buf)?;
        file.flush()?;
        Ok(next)
    }

    fn scan_max_revision(&self) -> io::Result<u64> {
        let generations = self.generations()?;
        let mut max_rev = 0u64;
        for &generation in generations.iter().rev().take(2) {
            let Some(directory) = present(File::open(self.generation(generation)))? else {
                continue;
            };
            directory.lock_shared()?;
            for stamp in self.stamps(generation)? {
                let pack = self.open(generation, &stamp)?;
                if let Some(pack) = pack
                    && pack.has_revised()
                {
                    max_rev = max_rev.max(pack.max_revision());
                }
            }
        }
        Ok(max_rev)
    }

    pub(super) fn revalidate_mutable_carries(
        &self,
        items: &mut Vec<QueuedWrite>,
    ) -> io::Result<()> {
        let mut carries: FxHashMap<_, _> = items
            .iter()
            .filter_map(|item| match item {
                QueuedWrite::Carry {
                    key,
                    revision: Some(expected),
                    ..
                } => Some((
                    *key,
                    CarryRevision {
                        expected: *expected,
                        found: false,
                        invalid: false,
                    },
                )),
                _ => None,
            })
            .collect();
        let generations = self.generations()?;
        let existing: FxHashMap<_, _> = self
            .packs
            .iter()
            .map(|listed| ((listed.generation, listed.stamp.as_str()), &listed.pack))
            .collect();
        for (index, &generation) in generations.iter().rev().take(2).enumerate() {
            let active = index == 0;
            let Some(directory) = present(File::open(self.generation(generation)))? else {
                continue;
            };
            directory.lock_shared()?;
            let mut packs = Vec::new();
            for stamp in self.stamps(generation)?.into_iter().rev() {
                let pack = match existing.get(&(generation, stamp.as_str())) {
                    Some(pack) => Some(PackRef::Borrowed(pack)),
                    None => self.open(generation, &stamp)?.map(PackRef::Owned),
                };
                if let Some(pack) = pack
                    && pack.as_ref().has_revised()
                {
                    packs.push(pack);
                }
            }
            drop(directory);
            for pack in packs {
                let pack = pack.as_ref();
                // Scan small indexes once for a batch. Probe larger packs
                // so a sparse carry never needs to scan the entire index.
                if pack.rows() <= carries.len() {
                    for (at, row, origin) in pack.revised_rows() {
                        if let Some(carry) = carries.get_mut(&((row.kind, row.name), origin)) {
                            carry.observe(pack, at, active);
                        }
                    }
                } else {
                    for (&(name, origin), carry) in &mut carries {
                        if !carry.invalid
                            && let Some(at) = pack.find(name.0, &name.1, |id| *id == origin)
                        {
                            carry.observe(pack, at, active);
                        }
                    }
                }
            }
            carries.retain(|_, carry| !carry.invalid);
        }

        items.retain(|item| match item {
            QueuedWrite::Carry {
                key,
                revision: Some(_),
                ..
            } => carries.get(key).is_some_and(|carry| carry.found),
            _ => true,
        });
        Ok(())
    }

    pub(super) fn merge(
        &mut self,
        generation: u64,
        max_pack_bytes: u64,
        capacity: u64,
    ) -> io::Result<()> {
        let Some(directory) = present(File::open(self.generation(generation)))? else {
            return Ok(());
        };
        if let Err(error) = directory.try_lock() {
            return match error {
                fs::TryLockError::WouldBlock => Ok(()),
                fs::TryLockError::Error(error) => Err(error),
            };
        }
        let full = capacity / 16;
        loop {
            let sized: Vec<_> = self
                .sized(generation)?
                .into_iter()
                .map(|(stamp, size)| (stamp, size.len))
                .collect();
            let tiers = sized
                .iter()
                .map(|(_, len)| (*len < full).then(|| tier(*len)))
                .collect::<Vec<_>>();
            let Some(end) = (MERGE..=tiers.len()).rev().find(|&end| {
                let run = &tiers[end - MERGE..end];
                run[0].is_some()
                    && run.iter().all(|t| *t == run[0])
                    && (max_pack_bytes == u64::MAX
                        || hpack::merge_size_bound(
                            sized[end - MERGE..end].iter().map(|(_, len)| *len),
                        ) <= max_pack_bytes)
            }) else {
                return Ok(());
            };
            let inputs = &sized[end - MERGE..end];
            let mut packs = Vec::with_capacity(MERGE);
            for (stamp, _) in inputs {
                let path = self.path(generation, stamp);
                let pack = match hpack::open(&path) {
                    Ok(file) => Pack::open(&file, &path, &self.key)?.ok(),
                    Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
                    Err(error) => return Err(error),
                };
                packs.extend(pack);
            }
            let mut entries = Vec::new();
            // Newest first, and `hpack::write` keeps the highest logical write
            // revision for each mutable key (breaking ties newest-first).
            for pack in packs.iter().rev() {
                for at in 0..pack.rows() {
                    let row = pack.row(at);
                    if let Some((revision, bytes)) = pack.entry_revised(at) {
                        entries.push(Put {
                            kind: row.kind,
                            name: row.name,
                            origin: pack.origin(at),
                            revision,
                            bytes: Entry::Packed(bytes),
                        });
                    }
                }
            }
            let newest = &inputs[MERGE - 1].0;
            let merged = format!("{}{}", &newest[..16], &stamp(SystemTime::now())?[16..]);
            self.write(generation, &merged, entries, false)?;
            for (stamp, _) in inputs {
                match fs::remove_file(self.path(generation, stamp)) {
                    Ok(()) => {}
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                    Err(error) => return Err(error),
                }
            }
        }
    }
}

#[cfg(any(test, feature = "native-test-fixtures"))]
pub(crate) type Restale = fn(&mut Vec<u8>, &hpack::Key, Name, [u8; 32], u64);

#[cfg(any(test, feature = "native-test-fixtures"))]
impl Packs {
    pub(crate) fn rewrite(
        &mut self,
        name: Name,
        origin: [u8; 32],
        stale: bool,
        restale: Option<Restale>,
        change: impl FnOnce(&[u8]) -> Option<Vec<u8>>,
    ) -> io::Result<bool> {
        self.commit()?;
        self.list()?;
        let Some((listed, at)) = self.packs.iter().find_map(|listed| {
            let at = listed.pack.find(name.0, &name.1, |id| *id == origin)?;
            Some((listed, at))
        }) else {
            return Ok(false);
        };
        let path = self.path(listed.generation, &listed.stamp);
        // Rows whose bytes already fail their check keep it: a rewrite
        // would otherwise re-check earlier damage into a valid entry.
        let mut stale_rows: Vec<(Name, [u8; 32], u64)> = (0..listed.pack.rows())
            .filter(|&row| row != at && listed.pack.entry(row).is_none())
            .map(|row| {
                let found = listed.pack.row(row);
                (
                    (found.kind, found.name),
                    listed.pack.origin(row),
                    found.check,
                )
            })
            .collect();
        if stale {
            stale_rows.push((name, origin, listed.pack.row(at).check));
        }
        let mut change = Some(change);
        let mut entries = Vec::new();
        for row in 0..listed.pack.rows() {
            let (revision, bytes) = listed.pack.raw_revised(row);
            let bytes = match row == at {
                true => match (change.take().unwrap())(&bytes) {
                    Some(bytes) => bytes,
                    None => continue,
                },
                false => bytes,
            };
            entries.push(Put {
                kind: listed.pack.row(row).kind,
                name: listed.pack.row(row).name,
                origin: listed.pack.origin(row),
                revision,
                bytes,
            });
        }
        let mut written = Vec::new();
        let staged = self.root.join(TMP).join("rewritten");
        let mut file = File::create(&staged)?;
        hpack::write(&mut file, &self.key, entries)?;
        if let Some(restale) = restale.filter(|_| !stale_rows.is_empty()) {
            written = fs::read(&staged)?;
            for (name, origin, check) in stale_rows {
                restale(&mut written, &self.key, name, origin, check);
            }
        }
        if !written.is_empty() {
            fs::write(&staged, written)?;
        }
        #[expect(
            clippy::disallowed_methods,
            reason = "cache pack: readers check each entry's checksum, so a torn pack is a miss"
        )]
        fs::rename(&staged, path)?;
        self.packs.clear();
        self.refused.clear();
        self.sizes.clear();
        self.listed = false;
        Ok(true)
    }

    pub(super) fn publish_rendezvous(&self) {
        use std::path::PathBuf;
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::time::{Duration, Instant};

        static ARMED: AtomicBool = AtomicBool::new(true);
        let (Some(store), Some(ready), Some(release)) = (
            std::env::var_os("HIRSEL_TEST_PACK_PUBLISH_STORE").map(PathBuf::from),
            std::env::var_os("HIRSEL_TEST_PACK_PUBLISH_READY").map(PathBuf::from),
            std::env::var_os("HIRSEL_TEST_PACK_PUBLISH_RELEASE").map(PathBuf::from),
        ) else {
            return;
        };
        if !self.root.starts_with(&store) || !ARMED.swap(false, Ordering::AcqRel) {
            return;
        }
        let staged_ready = ready.with_extension("tmp");
        let _ = fs::write(&staged_ready, format!("{}\n", std::process::id()));
        #[expect(
            clippy::disallowed_methods,
            reason = "test rendezvous signal; publishes nothing a reader trusts after a crash"
        )]
        let _ = fs::rename(&staged_ready, &ready);
        let deadline = Instant::now() + Duration::from_secs(60);
        while !release.exists() {
            assert!(
                Instant::now() < deadline,
                "pack publication rendezvous timed out waiting for {}",
                release.display()
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}
