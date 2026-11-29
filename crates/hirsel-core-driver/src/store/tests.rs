use super::Store;

#[test]
fn store_paths_keep_two_lowercase_hex_digits_per_digest_byte() {
    use hirsel_core_ids::ContentHash;

    let dir = tempfile::tempdir().unwrap();
    let store = Store::new(dir.path()).unwrap();
    let pattern = [0, 1, 16, 127, 128, 254, 255, 170];
    let key = ContentHash(std::array::from_fn(|i| pattern[i % pattern.len()]));
    assert_eq!(
        store.path(key),
        dir.path().join("0001107f80feffaa".repeat(4))
    );
}

#[test]
fn failed_archive_write_keeps_previous_root_and_removes_temporary() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::new(dir.path()).unwrap();
    let old = store.put(b"previous complete result").unwrap();
    store.select(crate::check_index::SELECTION, old).unwrap();
    let failure = store.archive(|writer| {
        use std::io::Write;
        writer.write_all(b"unfinished next result")?;
        Err(std::io::Error::other("injected publication failure"))
    });
    assert!(failure.is_err());
    assert_eq!(
        store.selection(crate::check_index::SELECTION).unwrap(),
        Some(old)
    );
    assert_eq!(
        store.get(old).unwrap().unwrap(),
        b"previous complete result"
    );
    // The record, the selection and `tmp`, which holds no temporary.
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 3);
    assert_eq!(
        std::fs::read_dir(dir.path().join("tmp")).unwrap().count(),
        0
    );
}

/// Law: a bounded write delivers exactly the concatenation of its parts,
/// in order, in writes of at most `WRITE_CHUNK` bytes, even when the
/// writer takes fewer bytes than offered, including mid-part.
#[test]
fn bounded_writes_deliver_the_parts_in_order() {
    struct Short {
        bytes: Vec<u8>,
        largest: usize,
    }
    impl std::io::Write for Short {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.write_vectored(&[std::io::IoSlice::new(buf)])
        }
        fn write_vectored(&mut self, bufs: &[std::io::IoSlice<'_>]) -> std::io::Result<usize> {
            let offered: usize = bufs.iter().map(|b| b.len()).sum();
            self.largest = self.largest.max(offered);
            // Take an uneven 7/9 of each offer, so writes end mid-part.
            let mut take = (offered * 7 / 9).max(1);
            let before = self.bytes.len();
            for buf in bufs {
                let n = buf.len().min(take);
                self.bytes.extend_from_slice(&buf[..n]);
                take -= n;
            }
            Ok(self.bytes.len() - before)
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let big: Vec<u8> = (0..600_000u32).map(|i| (i % 251) as u8).collect();
    let exact = vec![7u8; super::WRITE_CHUNK];
    let parts: [&[u8]; 6] = [b"abc", &[], &big, b"de", &exact, b"f"];
    let mut out = Short {
        bytes: Vec::new(),
        largest: 0,
    };
    super::write_bounded(&mut out, &parts).unwrap();
    assert_eq!(out.bytes, parts.concat());
    assert!(out.largest <= super::WRITE_CHUNK);
}
/// Law: opening a store removes every temporary no writer holds, file or
/// scratch directory, and keeps each one a live writer holds.
#[test]
fn opening_removes_leftover_temporaries_and_keeps_live_ones() {
    let dir = tempfile::tempdir().unwrap();
    let tmp = dir.path().join("tmp");
    let left = || {
        let mut names: Vec<_> = std::fs::read_dir(&tmp)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    };
    let store = Store::new(dir.path()).unwrap();
    let live = store.temporary().unwrap();
    let scratch = store.scratch().unwrap();
    std::fs::write(scratch.path().join("program"), b"linking").unwrap();
    // A crashed writer's file and scratch directory: nothing holds them.
    std::fs::write(tmp.join("1-0"), b"torn").unwrap();
    std::fs::create_dir(tmp.join("1-1")).unwrap();
    std::fs::write(tmp.join("1-1/entry.o"), b"").unwrap();
    Store::new(dir.path()).unwrap();
    let name = |p: &std::path::Path| p.file_name().unwrap().to_str().unwrap().to_owned();
    let mut live_names = vec![name(&live.path), name(scratch.path())];
    live_names.sort();
    assert_eq!(
        left(),
        live_names,
        "the live writer's temporaries alone stay"
    );
    assert!(scratch.path().join("program").exists());
    // Its writer gone without a rename, the temporary is a leftover.
    drop(live);
    drop(scratch);
    Store::new(dir.path()).unwrap();
    assert_eq!(left(), Vec::<String>::new());
}

/// Law: a sweep that falls between a temporary's create and its lock
/// (another opener of the store) never fails the writer: in either
/// window, before the writer opens what it locks or between that open
/// and the lock, it gets a live temporary, file or scratch directory,
/// which a later sweep keeps. The sweep removes only what it holds
/// locked; the writer, once locked, checks the path still names what it
/// locked and otherwise starts again. Bugs: the scratch directory,
/// reopened by path, was gone (NotFound, seen as
/// `parallel_builds_launch_at_once` failing in a shared store); a writer
/// that skipped the check would hold an unlinked directory. Buck target:
/// hirsel-core-driver unittest.
#[test]
fn a_sweep_before_the_lock_leaves_the_writer_a_live_temporary() {
    for window in [super::Window::BeforeOpen, super::Window::BeforeLock] {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path()).unwrap();
        super::SWEEP_BEFORE_LOCK.set(Some(window));
        let scratch = store.scratch().unwrap();
        super::SWEEP_BEFORE_LOCK.set(Some(window));
        let file = store.temporary().unwrap();
        Store::new(dir.path()).unwrap();
        assert!(
            scratch.path().is_dir(),
            "{window:?}: the scratch directory is live"
        );
        assert!(file.path.is_file(), "{window:?}: the temporary is live");
    }
}
