//! Physical local pack work during a compiler cache commit.
use super::{hpack, packs::Entry};
use serde::Serialize;
use std::{cell::Cell, fs::File, io};

#[derive(Clone, Copy, Debug, Default, Serialize)]
pub struct CommitWork {
    pub new_payload_bytes: u64,
    pub forwarded_payload_bytes: u64,
    pub pack_bytes: u64,
    pub syncs: u64,
}

thread_local! {
    static WORK: Cell<Option<CommitWork>> = const { Cell::new(None) };
}

pub fn enabled() -> bool {
    std::env::var_os("HIRSEL_TRACE_BUILD_COMMIT").is_some_and(|value| value == "1")
}

/// Observe the pack writes and syncs made by one commit on this thread.
pub fn observe_commit<T>(commit: impl FnOnce() -> T) -> (T, CommitWork) {
    struct Restore(Option<CommitWork>);
    impl Drop for Restore {
        fn drop(&mut self) {
            WORK.set(self.0);
        }
    }
    let previous = Restore(WORK.replace(Some(CommitWork::default())));
    let result = commit();
    let work = WORK.take().expect("commit work is active");
    drop(previous);
    (result, work)
}

pub(super) fn sync(file: &File) -> io::Result<()> {
    file.sync_all()?;
    if let Some(mut work) = WORK.get() {
        work.syncs += 1;
        WORK.set(Some(work));
    }
    Ok(())
}

pub(super) fn write_pack(
    file: &mut File,
    key: &hpack::Key,
    entries: Vec<hpack::Put<Entry>>,
) -> io::Result<()> {
    if let Some(mut work) = WORK.get() {
        let written = hpack::write_observed(file, key, entries, |entry| {
            let bytes = entry.len() as u64;
            match entry {
                Entry::Pending(_) => work.new_payload_bytes += bytes,
                Entry::Packed(_) => work.forwarded_payload_bytes += bytes,
            }
        })?;
        work.pack_bytes += written;
        WORK.set(Some(work));
    } else {
        hpack::write(file, key, entries)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::Store;
    use hirsel_core_ids::ContentHash;

    #[test]
    fn packs_commit_work_counts_completed_payload() {
        let directory = tempfile::tempdir().unwrap();
        let key = ContentHash::of_bytes(b"commit-work");
        let store = Store::cas(directory.path()).unwrap();
        let payload = b"one physical record";
        store.put_keyed(key, payload).unwrap();
        let (committed, work) = observe_commit(|| store.commit());
        committed.unwrap();
        assert_eq!(work.new_payload_bytes, payload.len() as u64);
        assert!(work.pack_bytes > work.new_payload_bytes);
        assert_eq!(work.forwarded_payload_bytes, 0);
        drop(store);

        let store = Store::cas(directory.path()).unwrap();
        assert_eq!(store.get(key).unwrap().as_deref(), Some(payload.as_slice()));
        let (committed, unchanged) = observe_commit(|| store.commit());
        committed.unwrap();
        assert_eq!(unchanged.new_payload_bytes, 0);
        assert_eq!(unchanged.forwarded_payload_bytes, 0);
        assert_eq!(unchanged.pack_bytes, 0);
        assert_eq!(unchanged.syncs, 0);
    }
}
