use super::Store;

#[test]
fn product_pack_paths_and_bytes_are_reproducible() {
    use hirsel_core_ids::ContentHash;
    use std::{collections::BTreeMap, fs};

    let dir = tempfile::tempdir().unwrap();
    let keys: Vec<_> = (0u8..48)
        .map(|index| ContentHash::of_parts("store-repro-law", [&[index][..]]))
        .collect();
    let pack_tree = |run: &str, order: Vec<usize>| {
        let root = dir.path().join(run);
        let store = Store::new(&root).unwrap();
        for &index in &order {
            let origin = store.side(keys[index % 3]);
            origin.put_keyed(keys[index], &[index as u8; 19]).unwrap();
        }
        store.commit().unwrap();
        store
            .side(keys[0])
            .put_keyed(keys[0], b"new value")
            .unwrap();
        store.commit().unwrap();
        store.put_keyed(keys[0], b"local value").unwrap();
        store.commit().unwrap();
        drop(store);

        let reader = Store::cas_artifact(&root).unwrap();
        assert_eq!(
            reader.get(keys[0]).unwrap().as_deref(),
            Some(&b"local value"[..])
        );
        for index in 0..keys.len() {
            let expected = if index == 0 {
                b"new value".to_vec()
            } else {
                vec![index as u8; 19]
            };
            assert_eq!(
                reader.side(keys[index % 3]).get(keys[index]).unwrap(),
                Some(expected)
            );
        }
        let mut tree = BTreeMap::new();
        let mut directories = vec![root.clone()];
        while let Some(directory) = directories.pop() {
            for entry in fs::read_dir(directory).unwrap() {
                let path = entry.unwrap().path();
                let payload = if path.is_dir() {
                    directories.push(path.clone());
                    None
                } else {
                    Some(fs::read(&path).unwrap())
                };
                tree.insert(path.strip_prefix(&root).unwrap().to_owned(), payload);
            }
        }
        tree
    };
    let first = pack_tree("forward", (0..keys.len()).collect());
    let second = pack_tree("reverse", (0..keys.len()).rev().collect());
    assert_eq!(
        first.keys().collect::<Vec<_>>(),
        second.keys().collect::<Vec<_>>()
    );
    for (name, bytes) in first {
        assert!(bytes == second[&name], "pack {name:?} differs");
    }
}

#[test]
fn failed_archive_write_keeps_previous_root() {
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
/// Law: opening a store removes every temporary no writer holds, a
/// leftover file or scratch directory, and keeps each one a live writer
/// holds.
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
    let scratch = store.scratch().unwrap();
    std::fs::write(scratch.path().join("program"), b"linking").unwrap();
    // A crashed writer's file and scratch directory: nothing holds them.
    std::fs::write(tmp.join("1-0"), b"torn").unwrap();
    std::fs::create_dir(tmp.join("1-1")).unwrap();
    std::fs::write(tmp.join("1-1/entry.o"), b"").unwrap();
    Store::new(dir.path()).unwrap();
    let name = |p: &std::path::Path| p.file_name().unwrap().to_str().unwrap().to_owned();
    assert_eq!(
        left(),
        vec![name(scratch.path())],
        "the live writer's temporary alone stays"
    );
    assert!(scratch.path().join("program").exists());
    // Its writer gone, the temporary is a leftover.
    drop(scratch);
    Store::new(dir.path()).unwrap();
    assert_eq!(left(), Vec::<String>::new());
}

/// Law: a sweep that falls between a temporary's create and its lock
/// (another opener of the store) never fails the writer: in either
/// window, before the writer opens what it locks or between that open
/// and the lock, it gets a live scratch directory, which a later sweep
/// keeps. The sweep removes only what it holds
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
        Store::new(dir.path()).unwrap();
        assert!(
            scratch.path().is_dir(),
            "{window:?}: the scratch directory is live"
        );
    }
}

/// The bug: a filesystem out of inodes with disk space free was reported
/// as a bare "No space left on device", sending the user to free space they
/// already had. A full filesystem's error names the failing path, the store,
/// and the resource `statvfs(3)` says ran out: `f_bavail` blocks or, on a
/// filesystem that counts inodes (`f_files > 0`), `f_favail` inodes.
#[test]
fn a_full_filesystem_names_the_path_and_the_resource_that_ran_out() {
    use super::store_io::{Exhausted, Space, exhausted, on};
    use std::io;
    use std::path::Path;

    let space = |blocks_free, inodes, inodes_free| Space {
        fragment: 4096,
        blocks_free,
        inodes,
        inodes_free,
    };
    for (stat, expected) in [
        (
            space(256, 64, 0),
            Exhausted::Inodes {
                inodes: 64,
                free_bytes: 1 << 20,
            },
        ),
        (space(0, 64, 9), Exhausted::Blocks { free_inodes: 9 }),
        (space(0, 64, 0), Exhausted::Both),
        // btrfs keeps no inode table and reports `f_files == f_favail == 0`.
        (
            space(256, 0, 0),
            Exhausted::Neither {
                free_bytes: 1 << 20,
                free_inodes: 0,
            },
        ),
        (space(0, 0, 0), Exhausted::Blocks { free_inodes: 0 }),
    ] {
        assert_eq!(exhausted(stat), expected, "{stat:?}");
    }

    let (root, path) = (Path::new("/full/store"), Path::new("/full/store/tmp/7-1"));
    let full = || io::Error::from(io::ErrorKind::StorageFull);
    let inodes = on(root, path, full(), Some(space(256, 64, 0)));
    assert_eq!(inodes.kind(), io::ErrorKind::StorageFull);
    assert_eq!(
        inodes.to_string(),
        "/full/store/tmp/7-1: no space left on device: its filesystem has no free inodes \
         (0 of 64), though 1.0 MiB of disk space is free. The store directory is /full/store; \
         remove files there or place the store on another filesystem"
    );
    let blocks = on(root, path, full(), Some(space(0, 64, 9)));
    assert_eq!(
        blocks.to_string(),
        "/full/store/tmp/7-1: no space left on device: its filesystem has no free disk space \
         (9 inodes are free). The store directory is /full/store; remove files there or place \
         the store on another filesystem"
    );
}

#[test]
fn remove_damaged_persists_tombstone_immediately_without_drop_or_commit() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::cas(dir.path()).unwrap();
    let (address, _, framed) = Store::frame_body(b"head-bytes", b"ir-bytes", b"rows");
    store.write_framed(address, framed).unwrap();
    store.commit().unwrap();

    // Verify a fresh on-disk reader sees the head before removal.
    let mut disk_before = super::packs::Packs::new(
        dir.path().join("packs"),
        super::hpack::Key::user().unwrap(),
        super::packs::CAPACITY,
    );
    assert!(
        disk_before
            .get((super::kind::HEAD, address.0), super::hpack::LOCAL)
            .unwrap()
            .is_some()
    );

    // Call remove_damaged WITHOUT dropping `store` or calling `commit_all()`:
    // simulates an immediate error exit right after detecting a damaged body.
    store.remove_damaged(address).unwrap();

    // A brand-new independent Packs handle reading directly from disk must
    // immediately see the empty-head tombstone (so next process misses it).
    let mut disk_after = super::packs::Packs::new(
        dir.path().join("packs"),
        super::hpack::Key::user().unwrap(),
        super::packs::CAPACITY,
    );
    let head = disk_after
        .get((super::kind::HEAD, address.0), super::hpack::LOCAL)
        .unwrap()
        .expect("empty-head tombstone persisted on disk");
    assert!(head.as_ref().is_empty(), "tombstone must be empty head");
    assert!(store.get_body_head(address).unwrap().is_none());
}

#[test]
fn paired_body_copy_forward_keeps_ir_across_generation_flips() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("packs");
    let key = super::hpack::Key::of(&[23; 32]);
    let process = || super::packs::Packs::new(root.clone(), key.clone(), super::packs::CAPACITY);
    let body = hirsel_core_ids::ContentHash::of_parts("paired-body-law", [&b"fn"[..]]);
    let head_key = (super::kind::HEAD, body.0);
    let ir_key = (super::kind::IR, body.0);

    // Write body pair into g0 and flip to g1.
    let mut writer = process();
    writer
        .put_pair(
            super::hpack::LOCAL,
            (ir_key, std::sync::Arc::from(&b"module-ir"[..]), false),
            (head_key, std::sync::Arc::from(&b"module-head"[..]), true),
        )
        .unwrap();
    writer.commit().unwrap();
    writer.flip(0).unwrap();

    // A check-only reader reads ONLY the head (never the IR) and commits.
    let mut checker = process();
    assert_eq!(
        checker
            .get_paired(head_key, ir_key, super::hpack::LOCAL)
            .unwrap()
            .unwrap()
            .as_ref(),
        b"module-head"
    );
    checker.commit().unwrap();

    // Flip g1 -> g2 (deletes g0!). Because HEAD carried IR forward with it,
    // a fresh reader must still find BOTH HEAD and IR in g1.
    writer.flip(1).unwrap();
    let mut fresh = process();
    assert_eq!(
        fresh
            .get_paired(head_key, ir_key, super::hpack::LOCAL)
            .unwrap()
            .unwrap()
            .as_ref(),
        b"module-head"
    );
    assert_eq!(
        fresh
            .get(ir_key, super::hpack::LOCAL)
            .unwrap()
            .unwrap()
            .as_ref(),
        b"module-ir"
    );
}

/// Law (VC-03, VC-12): a content store root that exists is claimed or
/// claimable at its next open, `cache clean` never runs beside an open
/// store, and a clean or an open killed at any step is finished by the next
/// clean, which leaves neither a root nor a trash directory. Bugs: `clean`
/// renamed the root from under a live writer, whose next temporary
/// recreated it without `FORMAT`, so every later clean refused the store;
/// a clean killed while deleting left the store under a random sibling
/// that no cache command saw. Buck target: hirsel-core-driver unittest.
#[test]
fn clean_never_runs_beside_an_open_store_and_finishes_after_any_kill() {
    use super::collect::{self, KILL_AFTER};
    use std::fs;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("store");
    let trash = dir.path().join("store.trash");
    let populate = || {
        let store = Store::cas(&root).unwrap();
        fs::create_dir_all(root.join("images/a")).unwrap();
        fs::write(root.join("images/a/image"), [7u8; 4096]).unwrap();
        fs::create_dir_all(root.join("links")).unwrap();
        fs::write(root.join("links/slot"), [1u8; 10]).unwrap();
        drop(store.scratch().unwrap());
    };
    let gone = |why: String| {
        assert!(
            !root.exists() && !trash.exists(),
            "{why}: left {:?}",
            fs::read_dir(dir.path())
                .unwrap()
                .map(|e| e.unwrap().file_name())
                .collect::<Vec<_>>()
        );
    };

    // A writer open across a clean: the clean refuses and changes nothing,
    // the writer's next temporary lands in its claimed root, and once the
    // writer closes, a clean removes the store.
    populate();
    let writer = Store::cas(&root).unwrap();
    let refused = collect::clean(&root).expect_err("a clean beside an open store");
    assert!(refused.to_string().contains("store in use"), "{refused}");
    drop(writer.scratch().unwrap());
    assert!(root.join("FORMAT").is_file() && root.join("images/a/image").is_file());
    drop(writer);
    collect::clean(&root).unwrap();
    gone("after the writer closed".into());

    // An open killed at each of its steps.
    for n in 0.. {
        KILL_AFTER.set(Some(n));
        let opened = Store::cas(&root);
        KILL_AFTER.set(None);
        let finished = opened.is_ok();
        drop(opened);
        if let Err(e) = collect::clean(&root) {
            panic!("an open killed after {n} steps: {e}");
        }
        gone(format!("an open killed after {n} steps"));
        if finished {
            break;
        }
    }

    // A clean killed at each of its steps, then a writer opening and
    // closing the store before the next clean.
    for n in 0.. {
        populate();
        KILL_AFTER.set(Some(n));
        let cleaned = collect::clean(&root);
        KILL_AFTER.set(None);
        if n == 1 {
            // Killed before deleting anything from the trash: it holds the
            // whole store, `FORMAT`, the image and the link slot.
            assert!(cleaned.is_err() && !root.exists());
            assert_eq!(collect::stats(&root).unwrap().trash_bytes, 15 + 4096 + 10);
        }
        drop(Store::cas(&root).unwrap());
        if let Err(e) = collect::clean(&root) {
            panic!("a clean killed after {n} steps: {e}");
        }
        gone(format!("a clean killed after {n} steps"));
        if cleaned.is_ok() {
            break;
        }
    }
}

/// Law (compiler ruling 2026-12-06, `//:core-store-no-sync`): a cache
/// store's `FORMAT` is a cache claim written without a sync, so a crash may
/// leave it empty. The next open re-claims the store: it discards what the
/// store held and writes `FORMAT` again, and an open killed at any step of
/// that leaves a store the following open re-claims. Bug: an empty
/// `FORMAT` was neither claimed nor claimable, so every open trusted the
/// store's contents and every `clean` refused it. Buck target:
/// hirsel-core-driver unittest.
#[test]
fn an_empty_format_re_claims_the_store() {
    use super::collect::{self, KILL_AFTER};
    use std::fs;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("store");
    for n in 0.. {
        drop(Store::cas(&root).unwrap());
        fs::create_dir_all(root.join("images/a")).unwrap();
        fs::write(root.join("images/a/image"), [7u8; 16]).unwrap();
        fs::write(root.join("FORMAT"), b"").unwrap();
        KILL_AFTER.set(Some(n));
        let opened = Store::cas(&root);
        KILL_AFTER.set(None);
        let finished = opened.is_ok();
        drop(opened);
        drop(Store::cas(&root).unwrap());
        assert_eq!(
            fs::read(root.join("FORMAT")).unwrap(),
            b"hirsel store 1\n",
            "an open killed after {n} steps"
        );
        assert!(
            !root.join("images").exists(),
            "an open killed after {n} steps kept the store's contents"
        );
        collect::clean(&root).unwrap();
        if finished {
            break;
        }
    }
}

/// An entry of `bytes` bytes at `path` (`collect::Kind`): a directory
/// holding them for an image or product, the file itself for a slab host;
/// last used `at` seconds after the epoch.
fn gc_entry(path: &std::path::Path, bytes: usize, at: u64) {
    use std::fs;
    let file = if path.parent().unwrap().ends_with("slab") {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        path.to_owned()
    } else {
        fs::create_dir_all(path).unwrap();
        path.join("pages")
    };
    fs::write(file, vec![0u8; bytes]).unwrap();
    gc_age(path, at);
}

fn gc_age(path: &std::path::Path, at: u64) {
    use std::{time::Duration, time::SystemTime};
    std::fs::File::open(path)
        .unwrap()
        .set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(at))
        .unwrap();
}

/// 64 hex digits from `n`, a store entry's key.
fn gc_key(n: u8) -> String {
    format!("{n:02x}").repeat(32)
}

/// Law (V-06, 5387): `gc` brings the whole store under its capacity,
/// evicting package images, library products and slab hosts together,
/// least recently used first, and never one a process holds open (`pin`,
/// `pin_file`); a held entry stays and still counts. Entries are 40 KiB
/// and the capacity is 60 KiB under the store, so exactly the two oldest
/// entries no process holds go. A gc killed while deleting leaves the
/// entry in `tmp`, which the next open of the store sweeps. Bug: `cache gc`
/// evicted images only, and `products/` and `slab/` grew without bound
/// (38 GiB on one host, the store 3x its capacity). Buck target:
/// hirsel-core-driver unittest.
#[test]
fn gc_bounds_the_whole_store_least_recently_used_first_never_an_open_entry() {
    use super::collect::{self, KILL_AFTER};
    use std::fs;
    const ENTRY: usize = 40 << 10;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("store");
    drop(Store::cas(&root).unwrap());
    let held_product = root.join("products").join(gc_key(1));
    let held_slab = root.join("slab").join(gc_key(2));
    let old_image = root.join("images").join(gc_key(3));
    let old_slab = root.join("slab").join(gc_key(4));
    let new_product = root.join("products").join(gc_key(5));
    let new_image = root.join("images/received").join(gc_key(9)).join(gc_key(6));
    let all = [
        &held_product,
        &held_slab,
        &old_image,
        &old_slab,
        &new_product,
        &new_image,
    ];
    for (n, path) in all.into_iter().enumerate() {
        gc_entry(path, ENTRY, 100 * (n as u64 + 1));
    }
    let kinds = |s: collect::Stats| [s.images.entries, s.products.entries, s.slab.entries];
    let reader = Store::image(&held_product).unwrap();
    let host = collect::pin_file(&held_slab).unwrap().unwrap();
    // Held, and still the two least recently used.
    gc_age(&held_product, 100);
    gc_age(&held_slab, 200);

    let capacity = collect::stats(&root).unwrap().allocated_bytes - (60 << 10);
    collect::gc(&root, capacity, u64::MAX).unwrap();
    assert_eq!(
        all.map(|path| path.exists()),
        [true, true, false, false, true, true]
    );
    let stats = collect::stats(&root).unwrap();
    assert!(stats.allocated_bytes <= capacity);
    assert_eq!(kinds(stats), [1, 2, 1]);

    // Released, the held entries go like any other.
    drop((reader, host));
    collect::gc(&root, 0, 0).unwrap();
    assert_eq!(kinds(collect::stats(&root).unwrap()), [0, 0, 0]);

    // Killed between moving a slab host aside and deleting it.
    gc_entry(&old_slab, ENTRY, 200);
    KILL_AFTER.set(Some(0));
    let killed = collect::gc(&root, 0, 0);
    KILL_AFTER.set(None);
    assert!(killed.is_err() && !old_slab.exists());
    drop(Store::cas(&root).unwrap());
    assert_eq!(fs::read_dir(root.join("tmp")).unwrap().count(), 0);
}

/// Law (5387): a use marks an entry used, so `gc` orders by last use and not
/// by creation: an old product and slab host just opened through the pins
/// every reader takes (`Store::image`, `collect::pin_file`) survive, and a
/// newer pair nobody used goes. Bug: products and slab hosts were never
/// touched on use, and a read sets no time on a `relatime` or `noatime`
/// filesystem, so least recently used was least recently created. Buck
/// target: hirsel-core-driver unittest.
#[test]
fn gc_keeps_a_recently_used_old_entry_over_a_newer_unused_one() {
    use super::collect;
    const ENTRY: usize = 40 << 10;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("store");
    drop(Store::cas(&root).unwrap());
    let used_product = root.join("products").join(gc_key(1));
    let used_slab = root.join("slab").join(gc_key(2));
    let idle_product = root.join("products").join(gc_key(3));
    let idle_slab = root.join("slab").join(gc_key(4));
    gc_entry(&used_product, ENTRY, 100);
    gc_entry(&used_slab, ENTRY, 100);
    gc_entry(&idle_product, ENTRY, 200);
    gc_entry(&idle_slab, ENTRY, 200);
    // A first open lays out a product's packs, which alone dates its
    // directory; age both again after it, so only the use can.
    for (path, at) in [(&used_product, 100), (&idle_product, 200)] {
        drop(Store::image(path).unwrap());
        gc_age(path, at);
    }
    drop(Store::image(&used_product).unwrap());
    drop(collect::pin_file(&used_slab).unwrap().unwrap());

    let capacity = collect::stats(&root).unwrap().allocated_bytes - (60 << 10);
    collect::gc(&root, capacity, u64::MAX).unwrap();
    assert!(used_product.exists() && used_slab.exists());
    assert!(!idle_product.exists() && !idle_slab.exists());
}

/// Law (5397b): a root whose `FORMAT` holds the current store format is
/// ours whatever else it holds. Every name in it outside the store's own
/// entries is dead, left by our older code. `gc` removes it, a symlink
/// itself and never its target, and counts it. A store current code wrote
/// (packs, the layer, marker and check-index selections, an entry of each
/// kind) sheds nothing and keeps every live entry. Bug: `gc` refused a root
/// holding any such name before reading `FORMAT`, so old HCORE files,
/// package-store dirs and selection files left by pre-pack binaries
/// blocked every collection (61.6 GiB on one host). Buck target:
/// hirsel-core-driver unittest.
#[test]
fn gc_sheds_dead_root_names_of_a_claimed_store_and_never_a_live_one() {
    use super::collect;
    use std::os::unix::ffi::OsStrExt;
    use std::{ffi::OsStr, fs};
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("store");
    let store = Store::cas(&root).unwrap();
    let key = store.put(b"a record").unwrap();
    for name in [
        crate::layers::SELECTION,
        crate::layers::MARKER,
        crate::check_index::SELECTION,
    ] {
        store.select(name, key).unwrap();
    }
    drop(store);
    let live = [
        root.join("images").join(gc_key(1)),
        root.join("products").join(gc_key(2)),
        root.join("slab").join(gc_key(3)),
    ];
    for path in &live {
        gc_entry(path, 4096, 100);
    }
    let names = || {
        let mut names = fs::read_dir(&root)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect::<Vec<_>>();
        names.sort();
        names
    };
    let current = names();
    let collected = collect::gc(&root, u64::MAX, u64::MAX).unwrap();
    assert_eq!(collected.dead.entries, 0);
    assert_eq!(names(), current);
    let opened = Store::cas(&root).unwrap();
    assert_eq!(
        opened.selection(crate::check_index::SELECTION).unwrap(),
        Some(key)
    );
    drop(opened);

    let outside = dir.path().join("outside");
    fs::create_dir(&outside).unwrap();
    fs::write(outside.join("kept"), b"the user's").unwrap();
    fs::write(root.join(gc_key(4)), b"HCORE\0 frame").unwrap();
    fs::create_dir_all(root.join("1b/git")).unwrap();
    fs::write(root.join("1b/git").join(gc_key(5)), [0u8; 32]).unwrap();
    fs::write(root.join(OsStr::from_bytes(b"not\xffutf-8")), b"x").unwrap();
    std::os::unix::fs::symlink(&outside, root.join("package-images")).unwrap();
    let collected = collect::gc(&root, u64::MAX, u64::MAX).unwrap();
    assert_eq!(collected.dead.entries, 4);
    assert!(collected.dead.bytes > 0 && collected.freed >= collected.dead.bytes);
    assert_eq!(names(), current);
    assert_eq!(fs::read(outside.join("kept")).unwrap(), b"the user's");
    assert!(live.iter().all(|path| path.exists()));
}

/// Law (5397b): without the current `FORMAT` (none, or another store
/// revision's), a root holding one name outside the store's entries is not
/// ours: `gc` and `clean` refuse and change nothing, so a mistyped
/// `--store` never loses a file. Buck target: hirsel-core-driver unittest.
#[test]
fn gc_and_clean_refuse_an_unclaimed_root_with_a_stray_and_change_nothing() {
    use super::collect;
    use std::fs;
    for format in [None, Some(&b"hirsel store 2\n"[..])] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("store");
        fs::create_dir_all(root.join("packs")).unwrap();
        fs::write(root.join("notes.txt"), b"the user's").unwrap();
        if let Some(format) = format {
            fs::write(root.join("FORMAT"), format).unwrap();
        }
        let listing = || {
            let mut names = walkdir(dir.path());
            names.sort();
            names
        };
        let before = listing();
        assert!(collect::gc(&root, 0, 0).is_err());
        assert!(collect::clean(&root).is_err());
        assert_eq!(listing(), before);
    }
}

fn walkdir(path: &std::path::Path) -> Vec<std::path::PathBuf> {
    let mut found = vec![path.to_owned()];
    if std::fs::symlink_metadata(path).unwrap().is_dir() {
        for entry in std::fs::read_dir(path).unwrap() {
            found.extend(walkdir(&entry.unwrap().path()));
        }
    }
    found
}

/// Law (store-cap-on-write): with an explicit `gc` never called, after N
/// commits that together exceed `store_capacity_bytes`, the store's allocated
/// size is at or under the configured cap. Bug: `store_capacity_bytes` was
/// applied only on explicit `hirsel cache gc`, so normal builds grew the
/// store past its cap without bound. Buck target: hirsel-core-driver unittest.
#[test]
fn store_enforces_its_capacity_on_write_without_explicit_gc() {
    use super::collect;
    const CAP: u64 = 240 << 10;
    const ENTRY: usize = 40 << 10;
    collect::with_test_capacity(CAP, || {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("store");
        let store = Store::cas(&root).unwrap();
        for n in 1u8..=8 {
            let path = match n % 3 {
                0 => root.join("images").join(gc_key(n)),
                1 => root.join("products").join(gc_key(n)),
                _ => root.join("slab").join(gc_key(n)),
            };
            gc_entry(&path, ENTRY, 100 * u64::from(n));
            collect::commit_entry(&path).unwrap();
            store.put(&vec![n; 24 << 10]).unwrap();
            store.commit().unwrap();
        }
        drop(store);
        let stats = collect::stats(&root).unwrap();
        assert!(
            stats.allocated_bytes <= CAP,
            "store grew to {} bytes past cap {CAP}",
            stats.allocated_bytes
        );
    });
}

/// Law (store-cap-on-write): a store that already holds more than its cap
/// before its size counter was ever written is trimmed to the cap by its next
/// commit. Bug: the counter started at zero instead of the store's size, so a
/// pre-existing 33 GiB store counted 2 GiB and never trimmed (Verification,
/// 12-07). Buck target: hirsel-core-driver unittest.
#[test]
fn trim_on_write_counts_bytes_committed_before_the_counter_existed() {
    use super::collect;
    const CAP: u64 = 160 << 10;
    const ENTRY: usize = 40 << 10;
    collect::with_test_capacity(CAP, || {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("store");
        drop(Store::cas(&root).unwrap());
        for n in 1u8..=6 {
            gc_entry(
                &root.join("products").join(gc_key(n)),
                ENTRY,
                100 * u64::from(n),
            );
        }
        assert!(collect::stats(&root).unwrap().allocated_bytes > CAP);
        let trigger = root.join("products").join(gc_key(7));
        gc_entry(&trigger, 4 << 10, 700);
        collect::commit_entry(&trigger).unwrap();
        assert!(trigger.exists());
        let after = collect::stats(&root).unwrap().allocated_bytes;
        assert!(after <= CAP, "store stayed at {after} bytes past cap {CAP}");
    });
}

/// Law (store-cap-on-write): a trim-on-write that finds the gc lock held
/// returns immediately without blocking and leaves the commit intact; once
/// the lock is released, a subsequent commit triggers the trim and brings the
/// store under capacity. Buck target: hirsel-core-driver unittest.
#[test]
fn trim_on_write_skips_without_blocking_when_gc_lock_is_held() {
    use super::collect;
    const CAP: u64 = 160 << 10;
    const ENTRY: usize = 40 << 10;
    collect::with_test_capacity(CAP, || {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("store");
        drop(Store::cas(&root).unwrap());
        let held_gc = collect::lock_gc(&root).unwrap();
        let mut paths = Vec::new();
        for n in 1u8..=6 {
            let path = root.join("products").join(gc_key(n));
            gc_entry(&path, ENTRY, 100 * u64::from(n));
            collect::commit_entry(&path).unwrap();
            paths.push(path);
        }
        assert!(
            paths.iter().all(|path| path.exists()),
            "trim evicted entries while gc lock was held"
        );
        assert!(collect::stats(&root).unwrap().allocated_bytes > CAP);

        drop(held_gc);
        let trigger = root.join("products").join(gc_key(7));
        gc_entry(&trigger, ENTRY, 700);
        collect::commit_entry(&trigger).unwrap();
        assert!(trigger.exists());
        assert!(collect::stats(&root).unwrap().allocated_bytes <= CAP);
    });
}

/// Law (store-cap-on-write): the default store capacity is strictly larger
/// than pack capacity so packs do not crowd out images, products and slabs,
/// and stray `slab/.tmp*` files are swept on store open and on `gc` unless a
/// live writer holds `slab/` shared. Buck target: hirsel-core-driver unittest.
#[test]
fn default_store_capacity_exceeds_pack_capacity_and_sweeps_stray_slab_temps() {
    use super::collect;
    use std::fs;
    assert!(collect::DEFAULT_CAPACITY > super::packs::CAPACITY);
    assert_eq!(
        collect::pack_capacity(collect::DEFAULT_CAPACITY),
        super::packs::CAPACITY
    );

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("store");
    drop(Store::cas(&root).unwrap());

    let slab = root.join("slab");
    fs::create_dir_all(&slab).unwrap();
    let stray_open = slab.join(".tmp_stray_open");
    fs::write(&stray_open, vec![0u8; 16 << 10]).unwrap();
    drop(Store::cas(&root).unwrap());
    assert!(
        !stray_open.exists(),
        "store open must sweep stray slab/.tmp*"
    );

    let live_tmp = slab.join(".tmp_live_writer");
    fs::write(&live_tmp, vec![0u8; 16 << 10]).unwrap();
    let writer_hold = collect::hold_slab_dir(&slab).unwrap();
    drop(Store::cas(&root).unwrap());
    collect::gc(&root, u64::MAX, u64::MAX).unwrap();
    assert!(
        live_tmp.exists(),
        "live slab writer's .tmp* must not be swept while slab/ is held shared"
    );

    drop(writer_hold);
    let collected = collect::gc(&root, u64::MAX, u64::MAX).unwrap();
    assert!(!live_tmp.exists(), "gc must sweep stray slab/.tmp*");
    assert!(collected.freed >= (16 << 10));
}

/// Law (G-97 V2): `gc` sweeps a test run's key lock that no run took for
/// 90 minutes, never one a run holds or took since; and a dispute past its
/// age expires with this host's record it vetoed, so the contradicted pass
/// is never served again. Bug: a held lock is unlinked, and a second run of
/// its key locks a fresh file and executes beside the first; or an expired
/// dispute revives the pass it contradicted.
#[test]
fn gc_sweeps_only_stale_unheld_test_locks_and_expires_a_dispute_with_its_record() {
    use super::collect;
    use hirsel_core_ids::ContentHash;
    use std::fs::{self, File};
    use std::time::{Duration, SystemTime};
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("store");
    let (locks, disputes) = (root.join("locks"), root.join("disputes"));
    let remote = disputes.join("remote").join(gc_key(9));
    fs::create_dir_all(&locks).unwrap();
    fs::create_dir_all(&remote).unwrap();
    let ago = |minutes: u64| SystemTime::now() - Duration::from_secs(minutes * 60);
    let file = |path: std::path::PathBuf, at: SystemTime| {
        let file = File::create(&path).unwrap();
        file.set_modified(at).unwrap();
        (path, file)
    };
    let (stale, _) = file(locks.join(gc_key(1)), ago(91));
    let (held, holder) = file(locks.join(gc_key(2)), ago(91));
    holder.lock().unwrap();
    let (fresh, _) = file(locks.join(gc_key(3)), ago(89));
    let key = |n: u8| ContentHash([n; 32]);
    let store = Store::flat_reader(&root);
    for n in [4, 5] {
        store.put_mutable(key(n), b"contradicted pass").unwrap();
    }
    store.commit().unwrap();
    drop(store);
    let month = 31 * 24 * 60;
    let (expired, _) = file(disputes.join(key(4).to_string()), ago(month));
    let (vetoing, _) = file(disputes.join(key(5).to_string()), ago(60));
    let (quarantine, _) = file(remote.join(gc_key(6)), ago(month));
    let collected = collect::gc(&root, u64::MAX, u64::MAX).unwrap();
    assert!(!stale.exists() && held.exists() && fresh.exists());
    assert!(!expired.exists() && vetoing.exists() && !quarantine.exists());
    let passes = &collected.passes;
    assert_eq!((passes.locks, passes.expired, passes.disputes), (1, 2, 1));
    let store = Store::flat_reader(&root);
    let record = |n: u8| store.get_current_bounded(key(n), 1 << 20).unwrap();
    assert_eq!(record(4).as_deref(), Some(&[][..]));
    assert_eq!(record(5).as_deref(), Some(&b"contradicted pass"[..]));
}
