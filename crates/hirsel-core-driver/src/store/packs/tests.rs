use super::*;

fn sample(round: u64, at: u64, len: usize) -> (Name, Vec<u8>) {
    let mut name = [0; 32];
    name[..8].copy_from_slice(&round.to_be_bytes());
    name[8..16].copy_from_slice(&at.to_be_bytes());
    let bytes = (0..len)
        .map(|i| (round * 31 + at * 7 + i as u64) as u8)
        .collect();
    ((at as u8 % 6, name), bytes)
}

fn read(packs: &mut Packs, name: Name) -> Option<Vec<u8>> {
    packs
        .get(name, hpack::LOCAL)
        .unwrap()
        .map(|got| got.as_ref().to_vec())
}

fn put(packs: &mut Packs, (name, bytes): &(Name, Vec<u8>)) {
    packs
        .put(*name, hpack::LOCAL, Arc::from(bytes.as_slice()))
        .unwrap();
}

#[test]
fn file_limit_bounds_flush_copy_forward_and_merge() {
    use std::os::unix::process::CommandExt;
    use std::process::Command;

    const CHILD_ROOT: &str = "HIRSEL_PACK_FILE_LIMIT_TEST_ROOT";
    const LIMIT: u64 = 1021;
    let Some(root) = std::env::var_os(CHILD_ROOT).map(PathBuf::from) else {
        let dir = tempfile::tempdir().unwrap();
        let module = module_path!().split_once("::").unwrap().1;
        let test = format!("{module}::file_limit_bounds_flush_copy_forward_and_merge");
        let mut child = Command::new(std::env::current_exe().unwrap());
        child.args(["--exact", &test]).env(CHILD_ROOT, dir.path());
        // SAFETY: setrlimit is async-signal-safe and changes only the child.
        unsafe {
            child.pre_exec(|| {
                for (resource, bytes) in [(libc::RLIMIT_CORE, 0), (libc::RLIMIT_FSIZE, LIMIT)] {
                    let limit = libc::rlimit {
                        rlim_cur: bytes,
                        rlim_max: bytes,
                    };
                    if libc::setrlimit(resource, &limit) != 0 {
                        return Err(io::Error::last_os_error());
                    }
                }
                Ok(())
            });
        }
        let output = child.output().unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && stdout.contains("1 passed"),
            "{}\n{stdout}\n{}",
            output.status,
            String::from_utf8_lossy(&output.stderr)
        );
        return;
    };
    let key = Key::of(&[7; 32]);
    let mut writer = Packs::new(root.clone(), key.clone(), CAPACITY);
    let entries: Vec<_> = (0..11).map(|at| sample(0, at, 250)).collect();
    for entry in &entries {
        put(&mut writer, entry);
    }
    assert!(writer.stamps(0).unwrap().len() >= MERGE, "puts flush early");
    writer.commit().unwrap();
    // A 752-byte payload makes a 1020-byte pack. One more byte needs
    // eight more bytes on disk because the payload is padded.
    let exact = sample(1, 0, 752);
    let oversized = sample(1, 1, 753);
    put(&mut writer, &exact);
    put(&mut writer, &oversized);
    writer.commit().unwrap();
    assert_eq!(read(&mut writer, oversized.0).as_ref(), Some(&oversized.1));

    let check_packs = |packs: &Packs, generation| {
        let stamps = packs.stamps(generation).unwrap();
        assert!(stamps.len() >= MERGE, "{stamps:?}");
        for stamp in stamps {
            let len = fs::metadata(packs.path(generation, &stamp)).unwrap().len();
            assert!(len < LIMIT, "{len} bytes");
        }
    };
    check_packs(&writer, 0);
    let mut reader = Packs::new(root.clone(), key.clone(), CAPACITY);
    assert_eq!(read(&mut reader, oversized.0), None);
    for (name, bytes) in entries.iter().chain(std::iter::once(&exact)) {
        assert_eq!(read(&mut reader, *name).as_ref(), Some(bytes));
    }

    writer.flip(0).unwrap();
    let seed = sample(2, 0, 1);
    put(&mut writer, &seed);
    writer.commit().unwrap();
    let mut copier = Packs::new(root.clone(), key.clone(), CAPACITY);
    for (name, bytes) in entries.iter().chain(std::iter::once(&exact)) {
        assert_eq!(read(&mut copier, *name).as_ref(), Some(bytes));
    }
    let fresh = sample(2, 1, 250);
    put(&mut copier, &fresh);
    copier.commit().unwrap();
    check_packs(&copier, 1);
    fs::remove_dir_all(copier.generation(0)).unwrap();
    let mut reader = Packs::new(root.clone(), key.clone(), CAPACITY);
    for (name, bytes) in entries.iter().chain([&exact, &fresh, &seed]) {
        assert_eq!(read(&mut reader, *name).as_ref(), Some(bytes));
    }

    let small_root = root.join("small");
    let mut small = Packs::new(small_root.clone(), key.clone(), CAPACITY);
    let entries: Vec<_> = (0..MERGE as u64).map(|at| sample(0, at, 1)).collect();
    for entry in &entries {
        put(&mut small, entry);
        small.commit().unwrap();
    }
    let stamps = small.stamps(0).unwrap();
    assert_eq!(stamps.len(), 1, "four small packs can merge");
    assert!(fs::metadata(small.path(0, &stamps[0])).unwrap().len() < LIMIT);
    let mut reader = Packs::new(small_root, key, CAPACITY);
    for (name, bytes) in entries {
        assert_eq!(read(&mut reader, name), Some(bytes));
    }
}

#[test]
fn file_limit_size_checks_match_pack_layout() {
    let key = Key::of(&[8; 32]);
    let mut rows: Vec<_> = (0..34)
        .map(|at| (sample(0, at, at as usize % 9), [at as u8 % 3; 32]))
        .collect();
    let write_size = |rows: &[((Name, Vec<u8>), [u8; 32])]| {
        let entries = rows
            .iter()
            .map(|((name, bytes), origin)| Put {
                kind: name.0,
                name: name.1,
                origin: *origin,
                bytes,
            })
            .collect();
        let mut file = tempfile::tempfile().unwrap();
        hpack::write(&mut file, &key, entries).unwrap();
        file.metadata().unwrap().len()
    };
    let mut measured = hpack::Size::default();
    for (at, ((_, bytes), origin)) in rows.iter().enumerate() {
        let len = write_size(&rows[..=at]);
        assert_eq!(
            hpack::Size::single(bytes.len(), origin),
            write_size(&rows[at..=at]),
        );
        assert!(!measured.try_add(bytes.len(), *origin, None, len - 1));
        assert!(measured.try_add(bytes.len(), *origin, None, len));
    }
    let (first, rest) = rows.split_at(31);
    let lengths = std::iter::once(write_size(first)).chain(rest.chunks(1).map(write_size));
    let bound = hpack::merge_size_bound(lengths);
    assert!(bound >= write_size(&rows), "merged FANO grows at 32 rows");

    let old_len = rows[0].0.1.len();
    rows[0].0.1 = vec![0; 9];
    let len = write_size(&rows);
    assert!(!measured.try_add(9, rows[0].1, Some(old_len), len - 1));
    assert!(measured.try_add(9, rows[0].1, Some(old_len), len));
}

/// Commits of varied sizes, each by a fresh process, with a hot set read
/// every round: no hot entry is ever lost across a merge or a flip, an
/// entry nobody reads for two generations is collected, no tier below
/// the full size keeps four adjacent packs, and the directory never
/// holds more than the capacity and one pack. Oracles: the bytes put,
/// and the collection and merge rules of the module documentation.
#[test]
fn hot_entries_survive_merges_and_flips_and_the_capacity_holds() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("store");
    let key = Key::of(&[3; 32]);
    let capacity = 24 << 20;
    let hot: Vec<_> = (0..16)
        .map(|at| sample(0, at, 4096 + at as usize))
        .collect();
    let mut first = Packs::new(root.clone(), key.clone(), capacity);
    for entry in &hot {
        put(&mut first, entry);
    }
    first.commit().unwrap();
    let cold = sample(1, 0, 100);
    let mut second = Packs::new(root.clone(), key.clone(), capacity);
    put(&mut second, &cold);
    second.commit().unwrap();
    let mut flips = 0;
    let mut last = 0;
    for round in 2..400u64 {
        let mut process = Packs::new(root.clone(), key.clone(), capacity);
        for (name, bytes) in &hot {
            assert_eq!(
                read(&mut process, *name).as_ref(),
                Some(bytes),
                "round {round}"
            );
        }
        let fresh = sample(round, 0, 1000 + (round as usize * 7919) % 300_000);
        put(&mut process, &fresh);
        process.commit().unwrap();
        let generations = process.generations().unwrap();
        let active = *generations.last().unwrap();
        if active != last {
            flips += 1;
            last = active;
        }
        assert!(generations.len() <= 2, "round {round}: {generations:?}");
        let mut total = 0;
        for &generation in &generations {
            total += process.allocated(generation).unwrap();
            let tiers = process
                .stamps(generation)
                .unwrap()
                .iter()
                .map(|stamp| fs::metadata(process.path(generation, stamp)).unwrap().len())
                .map(|len| (len < capacity / 16).then(|| tier(len)))
                .collect::<Vec<_>>();
            if generation == active {
                for run in tiers.windows(MERGE) {
                    assert!(
                        run[0].is_none() || run.iter().any(|t| *t != run[0]),
                        "round {round}: {tiers:?}"
                    );
                }
            }
        }
        // Every pack here is smaller than 512 KiB.
        assert!(total <= capacity + (512 << 10), "round {round}: {total}");
        if flips >= 2 {
            let mut late = Packs::new(root.clone(), key.clone(), capacity);
            assert_eq!(
                read(&mut late, cold.0),
                None,
                "round {round}: cold survived"
            );
        }
    }
    assert!(flips >= 2, "the law flips at least twice: {flips}");
}

/// A build that has begun reading a generation keeps reading it after
/// another process's flips unlink it, and copies forward what it read:
/// a std side's later parts never vanish mid-link (the `.std-lock` pin
/// this replaces). Oracle: the bytes put; the second flip removes `g0`
/// by the module documentation's rule.
#[test]
fn a_reader_keeps_a_generation_another_process_flips_away() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("store");
    let key = Key::of(&[5; 32]);
    let capacity = 64 << 10;
    let (early, late) = (sample(0, 1, 100), sample(0, 2, 100));
    let mut writer = Packs::new(root.clone(), key.clone(), capacity);
    put(&mut writer, &early);
    put(&mut writer, &late);
    writer.commit().unwrap();
    let mut build = Packs::new(root.clone(), key.clone(), capacity);
    assert_eq!(read(&mut build, early.0), Some(early.1.clone()));
    for round in 1..=2 {
        let mut other = Packs::new(root.clone(), key.clone(), capacity);
        put(&mut other, &sample(round, 0, 40 << 10));
        other.commit().unwrap();
    }
    assert!(!root.join("g0").exists(), "two flips remove g0");
    // A miss lists the directory again, without g0.
    assert_eq!(read(&mut build, sample(9, 9, 1).0), None);
    assert_eq!(read(&mut build, late.0), Some(late.1.clone()));
    assert_eq!(read(&mut build, early.0), Some(early.1));
    build.commit().unwrap();
    let mut next = Packs::new(root, key, capacity);
    assert_eq!(read(&mut next, late.0), Some(late.1));
}

#[test]
fn scratch_comparison_uses_visible_keys_and_payload_bytes() {
    let dir = tempfile::tempdir().unwrap();
    let left = dir.path().join("left");
    let right = dir.path().join("right");
    let stores = ["store".to_owned()];
    let open = |run: &Path| {
        let key = Key::at(&run.join("home/state/hirsel/store.key")).unwrap();
        Packs::new(run.join("store"), key, CAPACITY)
    };
    let mut left_store = open(&left);
    let mut right_store = open(&right);
    let name = (1, [7; 32]);
    let other_kind = (2, name.1);
    let origin = [12; 32];
    let write = |store: &mut Packs, name, origin, bytes: &[u8]| {
        store.put(name, origin, Arc::from(bytes)).unwrap();
    };
    write(&mut left_store, name, hpack::LOCAL, b"local");
    write(&mut left_store, name, origin, b"old");
    left_store.commit().unwrap();
    write(&mut left_store, name, origin, b"new");
    write(&mut left_store, other_kind, origin, b"other");
    left_store.commit().unwrap();

    write(&mut right_store, other_kind, origin, b"other");
    write(&mut right_store, name, origin, b"new");
    write(&mut right_store, name, hpack::LOCAL, b"local");
    right_store.commit().unwrap();
    super::repro::compare_pack_stores(&left, &right, &stores).unwrap();

    write(&mut right_store, name, origin, b"bad");
    right_store.commit().unwrap();
    let compare = || super::repro::compare_pack_stores(&left, &right, &stores);
    assert!(
        compare()
            .unwrap_err()
            .to_string()
            .contains("payload differs")
    );

    write(&mut right_store, name, origin, b"new");
    write(&mut right_store, other_kind, hpack::LOCAL, b"extra");
    right_store.commit().unwrap();
    assert!(
        compare()
            .unwrap_err()
            .to_string()
            .contains("only in second run")
    );
}

#[test]
fn read_after_flip_survives_the_next_collection() {
    let dir = tempfile::tempdir().unwrap();
    let process = || Packs::new(dir.path().into(), Key::of(&[5; 32]), CAPACITY);
    let mut writer = process();
    let hot = sample(0, 1, 200);
    let cold = sample(0, 2, 200);
    put(&mut writer, &hot);
    put(&mut writer, &cold);
    writer.commit().unwrap();
    writer.flip(0).unwrap();
    let mut reader = process();
    assert_eq!(read(&mut reader, hot.0).as_ref(), Some(&hot.1));
    reader.commit().unwrap();
    writer.flip(1).unwrap();
    assert_eq!(read(&mut process(), hot.0), Some(hot.1));
    assert_eq!(read(&mut process(), cold.0), None);
}
