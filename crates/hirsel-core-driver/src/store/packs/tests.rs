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
                revision: None,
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

/// Mid-request `release_resident` drops resident pages without unmapping packs
/// from a generation another writer flipped away, whereas between-request
/// `settle` unmaps them once no reader holds bytes from them.
#[test]
fn release_resident_keeps_flipped_generation_readable_while_settle_unmaps_it() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("store");
    let key = Key::of(&[6; 32]);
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

    // Re-list after the flip moves `g0` into the unlinked tail (`at > visible`).
    assert_eq!(read(&mut build, sample(9, 9, 1).0), None);
    build.release_resident();
    assert_eq!(
        read(&mut build, late.0),
        Some(late.1),
        "mid-request release_resident must keep flipped g0 readable"
    );

    // Between requests, commit clears `forward` and `settle` unmaps `g0`.
    build.commit().unwrap();
    let unlinked_before = build.packs.len().saturating_sub(build.visible);
    assert!(unlinked_before > 0, "g0 stays mapped until settle");
    build.settle();
    assert_eq!(
        build.packs.len(),
        build.visible,
        "between-request settle must unmap retired packs once unread"
    );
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

#[test]
fn mutable_copy_forward_never_resurrects_superseded_value() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("packs");
    let key = Key::of(&[11; 32]);
    let process = || Packs::new(root.clone(), key.clone(), CAPACITY);
    let mutable_key = (4u8, [0x42; 32]);
    let hot_key = (4u8, [0x43; 32]);
    let unrelated = sample(0, 1, 64);

    // g0 holds mutable_key -> "A" (rev 1) and hot_key -> "hot" (rev 1).
    let mut writer = process();
    writer
        .put_mutable(mutable_key, hpack::LOCAL, Arc::from(&b"A"[..]))
        .unwrap();
    writer
        .put_mutable(hot_key, hpack::LOCAL, Arc::from(&b"hot"[..]))
        .unwrap();
    writer.commit().unwrap();
    writer.flip(0).unwrap();

    // g1 exists with an unrelated pack.
    let mut g1_seed = process();
    put(&mut g1_seed, &unrelated);
    g1_seed.commit().unwrap();

    // Reader 1 reads both mutable keys from g0 into its carry-forward queue.
    let mut reader = process();
    assert_eq!(read(&mut reader, mutable_key).as_deref(), Some(&b"A"[..]));
    assert_eq!(read(&mut reader, hot_key).as_deref(), Some(&b"hot"[..]));

    // Another process updates mutable_key -> "B" (rev 2) in g1.
    let mut updater = process();
    updater
        .put_mutable(mutable_key, hpack::LOCAL, Arc::from(&b"B"[..]))
        .unwrap();
    updater.commit().unwrap();

    // Reader 1 now commits its carry-forward queue with a newer wall-clock stamp.
    // Its stale carry for mutable_key ("A", rev 1) must be dropped at publication,
    // while its non-superseded carry for hot_key ("hot", rev 1) is promoted to g1.
    reader.commit().unwrap();

    // Fresh reader sees "B" (not "A") and "hot".
    let mut fresh = process();
    assert_eq!(read(&mut fresh, mutable_key).as_deref(), Some(&b"B"[..]));
    assert_eq!(read(&mut fresh, hot_key).as_deref(), Some(&b"hot"[..]));

    // Verify stale "A" was dropped from g1 rather than merely shadowed: flip g1->g2
    // and g2->g3 while carrying only hot_key (never reading mutable_key).
    // If "A" had been written into g2 or g1 after "B", or carried into g2, it
    // could resurface. With drop-at-publication, neither "A" nor "B" survives.
    writer.flip(1).unwrap();
    let mut hot_reader = process();
    assert_eq!(read(&mut hot_reader, hot_key).as_deref(), Some(&b"hot"[..]));
    hot_reader.commit().unwrap();
    writer.flip(2).unwrap();
    let mut after_aging = process();
    assert_eq!(read(&mut after_aging, mutable_key), None);
    assert_eq!(
        read(&mut after_aging, hot_key).as_deref(),
        Some(&b"hot"[..])
    );
}

#[test]
fn merge_preserves_mutable_write_revision_and_recovers_corrupt_counter() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("packs");
    let key = Key::of(&[13; 32]);
    let process = || Packs::new(root.clone(), key.clone(), CAPACITY);
    let mutable_key = (4u8, [0x77; 32]);

    // Write 4 separate commits so g0 triggers a merge of 4 small tier-0 packs.
    for round in 0..MERGE as u64 {
        let mut p = process();
        let value = format!("val-{round}");
        p.put_mutable(mutable_key, hpack::LOCAL, Arc::from(value.as_bytes()))
            .unwrap();
        p.commit().unwrap();
    }
    assert_eq!(
        process().stamps(0).unwrap().len(),
        1,
        "merged into one pack"
    );
    assert_eq!(
        read(&mut process(), mutable_key).as_deref(),
        Some(&b"val-3"[..])
    );

    // Corrupt the revision counter file on disk (as a power loss could leave it).
    // The next mutable write must recover max_revision from disk and strictly exceed it.
    fs::write(root.join(REV), b"torn").unwrap();
    let mut next = process();
    next.put_mutable(mutable_key, hpack::LOCAL, Arc::from(&b"val-4"[..]))
        .unwrap();
    next.commit().unwrap();
    assert_eq!(
        read(&mut process(), mutable_key).as_deref(),
        Some(&b"val-4"[..])
    );

    // A signed pack must reject local write revisions.
    let mut out = Vec::new();
    let dummy_sign = |_: &[u8]| Ok(vec![0u8; 64]);
    let cosign = [hpack::Cosign {
        key: hpack::Verifier::Ed25519(&[0; 32]),
        sign: &dummy_sign,
    }];
    let err = hpack::write_sealed(
        &mut out,
        hpack::Seal::Signed(&cosign),
        vec![Put {
            kind: 4,
            name: [1; 32],
            origin: hpack::LOCAL,
            revision: Some(1),
            bytes: b"bad".as_slice(),
        }],
    )
    .unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
}

#[test]
fn concurrent_shared_cache_writes_never_corrupt_body_pairs() {
    use std::process::Command;

    const WORKER_ROOT: &str = "HIRSEL_PACK_CONCURRENCY_TEST_ROOT";
    const WORKER_ID: &str = "HIRSEL_PACK_CONCURRENCY_TEST_ID";
    let key = Key::of(&[19; 32]);
    let capacity = 512 << 10;

    if let (Some(root), Some(id)) = (
        std::env::var_os(WORKER_ROOT).map(PathBuf::from),
        std::env::var(WORKER_ID)
            .ok()
            .and_then(|v| v.parse::<u64>().ok()),
    ) {
        let mut packs = Packs::new(root.clone(), key, capacity);
        let sel_key = (4u8, [0xaa; 32]);
        for step in 0..40u64 {
            let mut body_id = [0u8; 32];
            body_id[..8].copy_from_slice(&id.to_be_bytes());
            body_id[8..16].copy_from_slice(&step.to_be_bytes());
            let head_key = (2u8, body_id);
            let ir_key = (3u8, body_id);
            let head_bytes = format!("head-{id}-{step}").into_bytes();
            let ir_bytes = vec![(id as u8).wrapping_add(step as u8); 4096];
            packs
                .put_pair(
                    hpack::LOCAL,
                    (ir_key, Arc::from(ir_bytes.as_slice()), false),
                    (head_key, Arc::from(head_bytes.as_slice()), true),
                )
                .unwrap();
            packs
                .put_mutable(
                    sel_key,
                    hpack::LOCAL,
                    Arc::from(format!("sel-{id}-{step}").as_bytes()),
                )
                .unwrap();
            packs.commit().unwrap();

            // Leave a simulated crash-torn staged pack in tmp/ on early rounds:
            // readers and merges must never observe or choke on it.
            if step == 5 {
                let torn = root.join(TMP).join(format!("torn-{id}.hpack"));
                let _ = fs::write(torn, b"HIRSELPKtruncated");
            }

            // Probe both our own and peer bodies: if HEAD is visible, IR must
            // also be visible and match byte for byte (never orphaned).
            for peer in 0..4u64 {
                let mut probe = [0u8; 32];
                probe[..8].copy_from_slice(&peer.to_be_bytes());
                probe[8..16].copy_from_slice(&step.to_be_bytes());
                let p_head = (2u8, probe);
                let p_ir = (3u8, probe);
                let mut reader = Packs::new(root.clone(), Key::of(&[19; 32]), capacity);
                if let Some(head) = reader.get_paired(p_head, p_ir, hpack::LOCAL).unwrap() {
                    let expected_head = format!("head-{peer}-{step}");
                    assert_eq!(head.as_ref(), expected_head.as_bytes());
                    let ir = reader
                        .get(p_ir, hpack::LOCAL)
                        .unwrap()
                        .expect("IR must be present whenever HEAD is visible");
                    let expected_ir = vec![(peer as u8).wrapping_add(step as u8); 4096];
                    assert_eq!(ir.as_ref(), expected_ir.as_slice());
                }
            }
        }
        return;
    }

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("shared-packs");
    let module = module_path!().split_once("::").unwrap().1;
    let test = format!("{module}::concurrent_shared_cache_writes_never_corrupt_body_pairs");
    let exe = std::env::current_exe().unwrap();
    let mut handles = Vec::new();
    for worker in 0..4u64 {
        let exe = exe.clone();
        let root = root.clone();
        let test = test.clone();
        handles.push(std::thread::spawn(move || {
            Command::new(&exe)
                .args(["--exact", &test])
                .env(WORKER_ROOT, &root)
                .env(WORKER_ID, worker.to_string())
                .output()
                .unwrap()
        }));
    }
    for (worker, handle) in handles.into_iter().enumerate() {
        let output = handle.join().unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && stdout.contains("1 passed"),
            "worker {worker} failed: {}\n{stdout}\n{}",
            output.status,
            String::from_utf8_lossy(&output.stderr)
        );
    }
    // Every surviving HEAD across the live generations must have a matching IR.
    let mut verify = Packs::new(root, key, capacity);
    for name in verify.names(2u8, hpack::LOCAL).unwrap() {
        if verify
            .get_paired((2u8, name), (3u8, name), hpack::LOCAL)
            .unwrap()
            .is_some()
        {
            assert!(
                verify.get((3u8, name), hpack::LOCAL).unwrap().is_some(),
                "surviving HEAD has missing IR"
            );
        }
    }
}

/// Bug law: every fresh `Packs` and every lookup miss hashed the whole index
/// of each pack in the cache again, and a pack another key wrote was opened
/// and refused on every listing, so a launcher's genesis admission grew with
/// the shared cache, not with what it read. A pack is checked whole once per
/// process for each version of its file under each key, passed or refused;
/// a write in place is checked again.
#[test]
fn a_pack_index_is_checked_once_per_version_of_its_file() {
    let dir = tempfile::tempdir().unwrap();
    let key = Key::of(&[6; 32]);
    let process = |key: &Key| Packs::new(dir.path().into(), key.clone(), CAPACITY);
    let entry = sample(0, 1, 300);
    let mut writer = process(&key);
    put(&mut writer, &entry);
    writer.commit().unwrap();
    let pack = fs::read_dir(dir.path().join("g0"))
        .unwrap()
        .map(|row| row.unwrap().path())
        .find(|path| path.extension().is_some_and(|ext| ext == "hpack"))
        .unwrap();
    let checks = || hpack::verified::tests::index_checks(&pack);
    for _ in 0..3 {
        assert_eq!(read(&mut process(&key), entry.0), Some(entry.1.clone()));
    }
    assert_eq!(checks(), 1, "an unchanged pack was checked again");
    // The other key refuses the pack once; its next read, the second
    // listing a miss makes included, reuses the refusal.
    let other = Key::of(&[7; 32]);
    assert_eq!(read(&mut process(&other), entry.0), None);
    assert_eq!(checks(), 2, "the other key did not check the pack once");
    assert_eq!(read(&mut process(&other), entry.0), None);
    assert_eq!(read(&mut process(&key), entry.0), Some(entry.1.clone()));
    assert_eq!(checks(), 2, "a verdict on an unchanged pack was not reused");
    // Flip a byte of the first row's name in place. A later write moves the
    // file's times; set one explicitly so the law does not hang on the
    // filesystem's timestamp granularity.
    let mut bytes = fs::read(&pack).unwrap();
    let row = hpack::index_start(&bytes).unwrap() as usize;
    bytes[row + 8] ^= 1;
    let file = fs::OpenOptions::new().write(true).open(&pack).unwrap();
    std::os::unix::fs::FileExt::write_all_at(&file, &bytes[row + 8..row + 9], row as u64 + 8)
        .unwrap();
    let modified = file.metadata().unwrap().modified().unwrap();
    file.set_modified(modified + std::time::Duration::from_secs(1))
        .unwrap();
    assert_eq!(read(&mut process(&key), entry.0), None);
    assert_eq!(checks(), 3, "the rewritten pack was not checked once again");
}

/// C2-04 bug law: a product store's staging directory under `<store>/packs/tmp`
/// must be fenced with an exclusive flock while `commit_product` stages packs,
/// and opening a product store must sweep unlocked abandoned staging trees
/// without touching any live writer's locked staging tree.
#[test]
fn product_commit_fences_staging_dir_and_sweeps_abandoned_staging() {
    use std::os::fd::AsRawFd;

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let _initial = crate::store::Store::new(root).unwrap();

    let packs_tmp = root.join("packs").join(TMP);
    fs::create_dir_all(&packs_tmp).unwrap();

    // 1. An unlocked abandoned staging tree from a crashed writer is swept on open.
    let abandoned = packs_tmp.join(".tmp-abandoned");
    fs::create_dir(&abandoned).unwrap();
    fs::write(abandoned.join("partial.hpack"), b"torn").unwrap();

    // 2. A live writer's exclusively locked staging tree survives a concurrent sweep.
    let live = packs_tmp.join(".tmp-live");
    fs::create_dir(&live).unwrap();
    fs::write(live.join("active.hpack"), b"in-flight").unwrap();
    let live_lock = File::open(&live).unwrap();
    // SAFETY: live_lock owns a valid open directory fd for the duration of this test.
    assert_eq!(
        unsafe { libc::flock(live_lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) },
        0
    );

    let _sweeper = crate::store::Store::new(root).unwrap();
    assert!(
        !abandoned.exists(),
        "abandoned product staging dir must be swept on Store::new"
    );
    assert!(
        live.join("active.hpack").is_file(),
        "live locked product staging dir must survive concurrent Store::new sweep"
    );

    // 3. Releasing the live lock lets the next open sweep it.
    drop(live_lock);
    let _sweeper2 = crate::store::Store::new(root).unwrap();
    assert!(
        !live.exists(),
        "unlocked staging dir must be swept once its writer exits"
    );

    // 4. Concurrent product commits + concurrent Store::new opens succeed cleanly.
    let barrier = std::sync::Arc::new(std::sync::Barrier::new(4));
    let mut threads = Vec::new();
    for worker in 0..4usize {
        let root = root.to_path_buf();
        let barrier = std::sync::Arc::clone(&barrier);
        threads.push(std::thread::spawn(move || {
            barrier.wait();
            for round in 0..8usize {
                let store = crate::store::Store::new(&root).unwrap();
                let payload = vec![(worker * 31 + round) as u8; 1024];
                let _ = store.put(&payload).unwrap();
                store.commit().unwrap();
            }
        }));
    }
    for thread in threads {
        thread.join().unwrap();
    }
    assert!(
        fs::read_dir(&packs_tmp)
            .map(|mut it| it.next().is_none())
            .unwrap_or(true),
        "no staging dirs should remain after clean concurrent product commits"
    );
}
