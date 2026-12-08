/// Group directories (launch.md "Group directories"; RUNNER-SPEC §14.5 "Removing a
/// group", step 4). No request names a path. The law takes four group names: `g`, and the
/// hostile `../b`, `A` and `a/b`. A launcher that joined the raw name would resolve these
/// outside `STATE/groups`, into another directory, or to a leaf a case-insensitive file
/// system merges. For each name, every request that reaches a group's directory (a serving
/// start, a Store-control start, asset staging, an admission, `DeleteStore`) runs over each
/// state of the name's leaf:
/// - absent;
/// - a directory holding links aimed at bystanders and entries whose names are not UTF-8;
/// - a link to another group's directory.
///
/// After each request:
/// - the bystanders keep their content: group `b`'s directory, `STATE/groups/a`, `STATE/b`
///   and a tree outside `STATE`;
/// - `STATE/groups` holds only bystanders and the spelled-out leaves;
/// - a start or an admission over a link at the leaf is refused;
/// - a Store-control start over a missing leaf is refused and makes none;
/// - every child holds the leaf, by inode, as its cwd, and a Store-control child as its
///   Store slot too;
/// - `DeleteStore` answers `StoreDeleted` only once nothing is left at the leaf;
/// - the offline reader that a cold group's backup uses opens the
///   leaf's inode by the name alone, and refuses a link.
///
/// The oracle is inode identity and tree content, read at the leaves spelled out below.
#[test]
fn group_requests_touch_only_their_own_directory() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::{MetadataExt, symlink};

    /// Every entry beneath `root`, without following links: path, kind and content.
    fn tree(root: &Path) -> Vec<(PathBuf, String)> {
        let mut out = Vec::new();
        let mut stack = vec![root.to_owned()];
        while let Some(dir) = stack.pop() {
            for entry in fs::read_dir(&dir).unwrap() {
                let path = entry.unwrap().path();
                let meta = fs::symlink_metadata(&path).unwrap();
                let what = if meta.file_type().is_symlink() {
                    format!("link {:?}", fs::read_link(&path).unwrap())
                } else if meta.is_dir() {
                    stack.push(path.clone());
                    "dir".into()
                } else {
                    format!("file {:?}", fs::read(&path).unwrap())
                };
                out.push((path.strip_prefix(root).unwrap().to_owned(), what));
            }
        }
        out.sort();
        out
    }

    /// What is at `path`, without following a link: its kind and inode.
    fn at(path: &Path) -> Option<(bool, bool, u64, u64)> {
        let meta = fs::symlink_metadata(path).ok()?;
        Some((
            meta.file_type().is_symlink(),
            meta.is_dir(),
            meta.dev(),
            meta.ino(),
        ))
    }

    #[derive(Clone, Copy, PartialEq, Debug)]
    enum Leaf {
        Absent,
        Dir,
        Link,
    }
    #[derive(Clone, Copy, PartialEq, Debug)]
    enum Op {
        Serve,
        StoreControl,
        Stage,
        Admit,
        Delete,
    }

    let record = |rig: &Rig| rig.dir.path().join("record");
    let mut rig = rig(&[SLEEP]);
    // Image 0 records the inode of its cwd at an absolute path known once the rig exists.
    fs::write(
        rig.dir.path().join("image-0"),
        format!(
            "#!/bin/sh\nstat -c '%d %i' . >> '{}'\nexec sleep 30\n",
            record(&rig).display()
        ),
    )
    .unwrap();
    let worker = rig.dir.path().join("store-control");
    fs::write(
        &worker,
        format!(
            "#!/bin/sh\nstat -L -c '%d %i' /dev/fd/8 >> '{0}'\nstat -c '%d %i' . >> '{0}'\n",
            record(&rig).display()
        ),
    )
    .unwrap();
    fs::set_permissions(&worker, fs::Permissions::from_mode(0o755)).unwrap();
    rig.launcher.supervisor.store_control = Some(worker);

    let state_dir = rig.dir.path().join("state");
    let groups = state_dir.join("groups");
    // Each name and its leaf, spelled out by hand from launch.md's encoding.
    let names = [
        ("g", "g"),
        ("../b", "=2e=2e=2fb"),
        ("A", "=41"),
        ("a/b", "a=2fb"),
    ];
    // The bystanders: group `b`'s directory, where a raw `a/b` and `../b` would land
    // beneath and beside `STATE/groups`, and a tree outside `STATE` that links aim at.
    let other = groups.join("b");
    let sentinel = rig.dir.path().join("sentinel");
    let bystanders = [
        other.clone(),
        groups.join("a"),
        state_dir.join("b"),
        sentinel.clone(),
    ];
    for (n, dir) in bystanders.iter().enumerate() {
        fs::create_dir_all(dir.join("sub")).unwrap();
        fs::write(dir.join("keep"), format!("bystander {n}")).unwrap();
        fs::write(dir.join("sub/x"), b"nested").unwrap();
    }
    fs::create_dir_all(groups.join("a/b")).unwrap();
    fs::write(groups.join("a/b/keep"), b"a raw a/b").unwrap();
    let trees: Vec<_> = bystanders.iter().map(|dir| tree(dir)).collect();
    let mut expected_entries: BTreeSet<_> = ["a", "b"].map(String::from).into();
    expected_entries.extend(names.iter().map(|(_, leaf)| leaf.to_string()));

    let records = |rig: &Rig| {
        fs::read_to_string(record(rig))
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect::<Vec<_>>()
    };
    let await_records = |rig: &mut Rig, n: usize| {
        let end = Instant::now() + Duration::from_secs(10);
        while records(rig).len() < n {
            assert!(Instant::now() < end, "a child never recorded its directory");
            rig.launcher.turn(Duration::from_millis(20)).unwrap();
        }
        records(rig)
    };

    let mut generation = 0;
    for (name, spelled) in names {
        let group = Group {
            name: name.into(),
            incarnation: 1,
        };
        let child = |role: Role| Child {
            group: group.clone(),
            role,
        };
        let leaf = groups.join(spelled);
        let bind = rig.ask(Request::Bind(group.clone(), "127.0.0.1:0".into()));
        assert!(
            matches!(bind.as_slice(), [Event::Bound(g, _)] if *g == group),
            "{name:?}: {bind:?}"
        );
        for state in [Leaf::Absent, Leaf::Dir, Leaf::Link] {
            for op in [
                Op::Serve,
                Op::StoreControl,
                Op::Stage,
                Op::Admit,
                Op::Delete,
            ] {
                let case = format!("{name:?} {op:?} over {state:?}");
                generation += 1;
                match at(&leaf) {
                    Some((true, ..)) | Some((_, false, ..)) => fs::remove_file(&leaf).unwrap(),
                    Some(_) => fs::remove_dir_all(&leaf).unwrap(),
                    None => {}
                }
                match state {
                    Leaf::Absent => {}
                    Leaf::Dir => {
                        // Links beneath the leaf aimed at bystanders, and entries named by
                        // bytes that are not UTF-8, which a child may write.
                        fs::create_dir_all(leaf.join("sub")).unwrap();
                        symlink(&sentinel, leaf.join("escape")).unwrap();
                        symlink(&other, leaf.join("b")).unwrap();
                        fs::write(leaf.join(OsStr::from_bytes(b"\xff")), b"raw").unwrap();
                        symlink(&sentinel, leaf.join("sub").join(OsStr::from_bytes(b"\xfe")))
                            .unwrap();
                    }
                    Leaf::Link => symlink(&other, &leaf).unwrap(),
                }
                let before = at(&leaf);
                match op {
                    Op::Serve | Op::StoreControl => {
                        let (child, request, lines) = if op == Op::Serve {
                            let request = Request::Start(Launch {
                                group: group.clone(),
                                assembly: vec![0; 32],
                                args: vec!["app".into()],
                                mode: Mode::Serving(generation, serve(0, None)),
                                recording: None,
                                assets: None,
                                place: None,
                                seat: None,
                                memory: None,
                            });
                            (child(Role::Serving(generation)), request, 1)
                        } else {
                            let control = StoreControl {
                                activation: 5,
                                store: (11, 12),
                                binding: [4; 32],
                                allowance: 32 << 20,
                                n_place: 1 << 16,
                                witness: None,
                                claim: Vec::new(),
                                horizon: Vec::new(),
                                recipe: None,
                                opening_recipe: None,
                            };
                            let request = Request::Start(Launch {
                                group: group.clone(),
                                assembly: vec![0; 32],
                                args: Vec::new(),
                                mode: Mode::StoreControl(generation, control),
                                recording: None,
                                assets: None,
                                place: None,
                                seat: None,
                                memory: None,
                            });
                            (child(Role::StoreControl(generation)), request, 2)
                        };
                        let recorded = records(&rig).len();
                        let events = rig.ask(request);
                        let refused = state == Leaf::Link
                            || (op == Op::StoreControl && state == Leaf::Absent);
                        if refused {
                            assert!(
                                events
                                    .iter()
                                    .any(|e| matches!(e, Event::Refused(c, _) if *c == child)),
                                "{case}: {events:?}"
                            );
                            rig.launcher.turn(Duration::from_millis(50)).unwrap();
                            assert_eq!(records(&rig).len(), recorded, "{case}: a child ran");
                            assert_eq!(at(&leaf), before, "{case}: the leaf changed");
                        } else {
                            assert!(
                                events.contains(&Event::Launched(child.clone(), Phase::Started)),
                                "{case}: {events:?}"
                            );
                            let got = await_records(&mut rig, recorded + lines);
                            let (link, dir, dev, ino) = at(&leaf).unwrap();
                            assert!(!link && dir, "{case}: the leaf is not a directory");
                            if state == Leaf::Absent {
                                let mode =
                                    fs::symlink_metadata(&leaf).unwrap().permissions().mode()
                                        & 0o777;
                                assert_eq!(mode, 0o700, "{case}: leaf mode {mode:o}");
                            }
                            let want = format!("{dev} {ino}");
                            assert!(
                                got[recorded..].iter().all(|line| *line == want),
                                "{case}: {got:?} vs {want}"
                            );
                            if op == Op::Serve {
                                rig.ask(Request::Kill(child.clone()));
                            }
                            rig.until(|events| ended(events, &child));
                            rig.ask(Request::Acknowledge(child));
                        }
                    }
                    Op::Stage => {
                        rig.ask(Request::StageAssets(
                            group.clone(),
                            attempt(generation),
                            vec!["web".into()],
                            Vec::new(),
                            10_000,
                        ));
                        assert_eq!(at(&leaf), before, "{case}: the leaf changed");
                    }
                    Op::Admit => {
                        // This rig has no code store, so an admission the group's directory
                        // lets through fails for that reason instead.
                        let events = rig.ask(Request::Admit(
                            group.clone(),
                            attempt(generation),
                            Input::Publication(vec![0; 32]),
                            Approvals::default(),
                            10_000,
                        ));
                        let why = match events.as_slice() {
                            [Event::AdmissionFailed(a, Failure::Invalid(why))]
                                if *a == attempt(generation) =>
                            {
                                why
                            }
                            _ => panic!("{case}: {events:?}"),
                        };
                        if state == Leaf::Link {
                            assert!(why.contains("the group's directory"), "{case}: {why}");
                        } else {
                            assert_eq!(why, "the launcher has no code store", "{case}");
                        }
                        assert_eq!(at(&leaf), before, "{case}: the leaf changed");
                    }
                    Op::Delete => {
                        rig.ask(Request::DeleteStore(name.into()));
                        assert_eq!(
                            rig.until(|e| !e.is_empty()),
                            [Event::StoreDeleted(name.into())],
                            "{case}"
                        );
                        assert_eq!(at(&leaf), None, "{case}: left at the leaf");
                    }
                }
                for (dir, want) in bystanders.iter().zip(&trees) {
                    assert_eq!(&tree(dir), want, "{case}: {} changed", dir.display());
                }
                let entries: BTreeSet<_> = fs::read_dir(&groups)
                    .unwrap()
                    .map(|e| e.unwrap().file_name().into_string().unwrap())
                    .collect();
                assert!(
                    entries.is_subset(&expected_entries),
                    "{case}: STATE/groups holds {entries:?}"
                );
                let offline = super::group_dir::open_existing(&state_dir, name)
                    .map(|dir| (dir.metadata().unwrap().dev(), dir.metadata().unwrap().ino()));
                match at(&leaf) {
                    Some((false, true, dev, ino)) => {
                        assert_eq!(offline.unwrap(), (dev, ino), "{case}")
                    }
                    found => assert!(offline.is_err(), "{case}: {found:?} opened as {offline:?}"),
                }
            }
        }
    }
}

/// Place directories (`STATE/places/<P>/<I>/`, launch.md "Place directories", 9424 §3.3, §7):
/// - planted symlinks at `places/41` or `places/41/1` refuse starts without touching the target;
/// - non-incarnation entries (e.g. `bogus`, `01`) or incarnations above `I` refuse starts;
/// - `DropPlace(41, 1)` unlinks a symlink at `places/41/1` without touching its target and
///   removes `places/41` when empty, while leaving other incarnations intact;
/// - a failed drop (link at `places/41`, unwritable parent, live child in that leaf, zero
///   component) is NOT acknowledged with `PlaceDropped`;
/// - reaping: with a file planted in `places/41/1`, starting `(41, 3)` leaves `places/41/3`
///   empty and `places/41/1` gone, and a leaf a live child still works in is left until that
///   child exits.
#[test]
fn place_directories_refuse_links_reap_older_and_drop_safely() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::{MetadataExt, symlink};

    let at = |path: &Path| -> Option<(bool, bool, u64, u64)> {
        let meta = fs::symlink_metadata(path).ok()?;
        Some((
            meta.file_type().is_symlink(),
            meta.is_dir(),
            meta.dev(),
            meta.ino(),
        ))
    };

    let mut rig = rig(&[SLEEP]);
    let record = rig.dir.path().join("place-record");
    fs::write(
        rig.dir.path().join("image-0"),
        format!(
            "#!/bin/sh\nstat -c '%d %i' . >> '{}'\nexec sleep 30\n",
            record.display()
        ),
    )
    .unwrap();
    let state_dir = rig.dir.path().join("state");
    let places = state_dir.join("places");
    let groups = state_dir.join("groups");

    // Provision a bucket credential so seated launches receive valid seat rights.
    let vault = crate::sealed_store::Vault::at(&state_dir);
    vault
        .init(hirsel_core_net::host_envelope::public(&[41; 32]).unwrap())
        .unwrap();
    let recipient = vault.recipient().unwrap();
    let cred = br#"{"AccessKeyId":"AKIAPLACELAW","SecretAccessKey":"secret-place-law","Token":"","Expiration":"never"}"#;
    let ciphertext =
        crate::sealed_store::encrypt(crate::sealed_store::FLEET_WORKER, 1, &recipient, cred)
            .unwrap();
    vault
        .install(crate::sealed_store::FLEET_WORKER, &ciphertext, false)
        .unwrap();
    rig.launcher.supervisor.bucket = super::seat::Credentials::resolve(
        Some(format!("sealed:{}", crate::sealed_store::FLEET_WORKER)),
        false,
        &state_dir,
    )
    .unwrap();

    let seat = || Seat {
        endpoint: "http://127.0.0.1:9000".into(),
        region: "us-east-1".into(),
        bucket: "fleet".into(),
        prefix: "place/41/".into(),
    };
    let sentinel = rig.dir.path().join("place-sentinel");
    fs::create_dir_all(sentinel.join("sub")).unwrap();
    fs::write(sentinel.join("keep"), b"untouched").unwrap();

    let g1 = Group {
        name: "g1".into(),
        incarnation: 1,
    };
    let g2 = Group {
        name: "g2".into(),
        incarnation: 1,
    };
    for g in [&g1, &g2] {
        let ev = rig.ask(Request::Bind(g.clone(), "127.0.0.1:0".into()));
        assert!(matches!(ev.as_slice(), [Event::Bound(bound, _)] if bound == g));
    }

    let start_seated = |g: &Group, generation: u64, place: u64, inc: u64| {
        Request::Start(Launch {
            group: g.clone(),
            assembly: vec![0; 32],
            args: vec!["app".into()],
            mode: Mode::Serving(generation, serve(0, None)),
            recording: None,
            assets: None,
            place: Some((place, inc)),
            seat: Some(seat()),
            memory: None,
        })
    };

    // 1. A symlink planted at places/41 refuses the start and refuses DropPlace(41, 1).
    let p41 = places.join("41");
    symlink(&sentinel, &p41).unwrap();
    let c1 = Child {
        group: g1.clone(),
        role: Role::Serving(1),
    };
    let ev = rig.ask(start_seated(&g1, 1, 41, 1));
    assert!(
        ev.iter()
            .any(|e| matches!(e, Event::Refused(c, _) if *c == c1)),
        "link at places/41 must refuse start: {ev:?}"
    );
    rig.ask(Request::DropPlace(41, 1));
    let drop_ev = rig.idle(Duration::from_millis(120));
    assert!(
        !drop_ev.contains(&Event::PlaceDropped(41, 1)),
        "DropPlace over a symlinked places/41 must not acknowledge: {drop_ev:?}"
    );
    assert_eq!(fs::read(sentinel.join("keep")).unwrap(), b"untouched");
    fs::remove_file(&p41).unwrap();

    // 2. A symlink planted at places/41/1 refuses the start; DropPlace(41, 1) unlinks it
    //    without touching the sentinel, removes empty places/41, and answers PlaceDropped.
    fs::create_dir_all(&p41).unwrap();
    symlink(&sentinel, p41.join("1")).unwrap();
    let c2 = Child {
        group: g1.clone(),
        role: Role::Serving(2),
    };
    let ev = rig.ask(start_seated(&g1, 2, 41, 1));
    assert!(
        ev.iter()
            .any(|e| matches!(e, Event::Refused(c, _) if *c == c2)),
        "link at places/41/1 must refuse start: {ev:?}"
    );
    rig.ask(Request::DropPlace(41, 1));
    assert_eq!(
        rig.until(|e| !e.is_empty()),
        [Event::PlaceDropped(41, 1)],
        "DropPlace(41, 1) must remove the planted symlink leaf"
    );
    assert_eq!(at(&p41), None, "empty places/41 must be removed");
    assert_eq!(fs::read(sentinel.join("keep")).unwrap(), b"untouched");

    // 3. Failed leaf removal (unwritable parent dir when non-root, and zero components) is
    //    NOT acknowledged with PlaceDropped.
    rig.ask(Request::DropPlace(0, 1));
    rig.ask(Request::DropPlace(41, 0));
    assert!(
        rig.idle(Duration::from_millis(80)).is_empty(),
        "zero Place or incarnation DropPlace must not be acknowledged"
    );
    // SAFETY: geteuid has no failure.
    if unsafe { libc::geteuid() } != 0 {
        fs::create_dir_all(p41.join("1")).unwrap();
        fs::write(p41.join("1/data"), b"keep").unwrap();
        fs::set_permissions(&p41, fs::Permissions::from_mode(0o500)).unwrap();
        rig.ask(Request::DropPlace(41, 1));
        let ev = rig.idle(Duration::from_millis(120));
        assert!(
            !ev.contains(&Event::PlaceDropped(41, 1)),
            "failed DropPlace removal must not be acknowledged: {ev:?}"
        );
        fs::set_permissions(&p41, fs::Permissions::from_mode(0o700)).unwrap();
        assert!(
            p41.join("1").is_dir(),
            "leaf directory must remain after failed removal"
        );
    }

    // 4. Non-incarnation entries and incarnations above I refuse the start.
    for bad in ["bogus", "01", "5"] {
        fs::create_dir_all(p41.join(bad)).unwrap();
        let generation = 10 + bad.len() as u64;
        let child = Child {
            group: g1.clone(),
            role: Role::Serving(generation),
        };
        let ev = rig.ask(start_seated(&g1, generation, 41, 3));
        assert!(
            ev.iter()
                .any(|e| matches!(e, Event::Refused(c, _) if *c == child)),
            "places/41/{bad} must refuse start at incarnation 3: {ev:?}"
        );
        fs::remove_dir_all(p41.join(bad)).unwrap();
    }

    // 5. Reap: direct PlaceDirs::create(41, 3) with a file planted in places/41/1 leaves
    //    places/41/3 empty and places/41/1 gone; a dedicated serving launch in (41, 3) reaps
    //    places/41/1 (with links and non-UTF-8 entries), leaves places/41/3 with only `.xdg`,
    //    sets cwd to places/41/3, and creates no group directory.
    {
        let direct = super::place_dir::PlaceDirs::open(&state_dir).unwrap();
        fs::create_dir_all(p41.join("1")).unwrap();
        fs::write(p41.join("1/stale"), b"old").unwrap();
        let (_fd, deferred) = direct.create(41, 3, |_, _| false).unwrap();
        assert!(deferred.is_empty());
        assert_eq!(at(&p41.join("1")), None, "create(41, 3) must reap 41/1");
        assert!(
            fs::read_dir(p41.join("3")).unwrap().next().is_none(),
            "PlaceDirs::create(41, 3) must leave places/41/3 empty"
        );
        fs::remove_dir_all(&p41).unwrap();
    }
    fs::create_dir_all(p41.join("1")).unwrap();
    fs::write(p41.join("1/stale"), b"old").unwrap();
    symlink(&sentinel, p41.join("1/escape")).unwrap();
    fs::write(p41.join("1").join(OsStr::from_bytes(b"\xff")), b"raw").unwrap();
    let c3 = Child {
        group: g1.clone(),
        role: Role::Serving(3),
    };
    let ev = rig.ask(start_seated(&g1, 3, 41, 3));
    assert!(
        ev.contains(&Event::Launched(c3.clone(), Phase::Started)),
        "{ev:?}"
    );
    let end = Instant::now() + Duration::from_secs(10);
    while fs::read_to_string(&record)
        .unwrap_or_default()
        .lines()
        .count()
        < 1
    {
        assert!(Instant::now() < end);
        rig.launcher.turn(Duration::from_millis(20)).unwrap();
    }
    assert_eq!(at(&p41.join("1")), None, "reap must remove places/41/1");
    let (link, dir, dev, ino) = at(&p41.join("3")).unwrap();
    assert!(!link && dir);
    let entries: Vec<_> = fs::read_dir(p41.join("3"))
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    assert_eq!(
        entries,
        [".xdg"],
        "dedicated serving child in places/41/3 must have only .xdg, got {entries:?}"
    );
    assert_eq!(
        fs::read_to_string(&record).unwrap().lines().next().unwrap(),
        format!("{dev} {ino}"),
        "child cwd must be places/41/3"
    );
    assert!(!groups.join("g1").exists(), "no group directory is created");
    assert_eq!(fs::read(sentinel.join("keep")).unwrap(), b"untouched");

    // DropPlace(41, 3) while c3 is live is refused (not acknowledged).
    rig.ask(Request::DropPlace(41, 3));
    assert!(
        rig.idle(Duration::from_millis(120)).is_empty(),
        "DropPlace for a live child's leaf must not be acknowledged"
    );
    rig.ask(Request::Kill(c3.clone()));
    rig.until(|e| ended(e, &c3));
    rig.ask(Request::Acknowledge(c3));

    // DropPlace(41, 3) after exit removes the leaf and empty places/41.
    rig.ask(Request::DropPlace(41, 3));
    assert_eq!(rig.until(|e| !e.is_empty()), [Event::PlaceDropped(41, 3)]);
    assert_eq!(at(&p41), None);

    // 6. Live child reap deferral: child A runs in places/42/1; child B starts in places/42/3.
    //    places/42/1 stays while child A is live, and is removed when child A's exit is reaped.
    let p42 = places.join("42");
    let ca = Child {
        group: g1.clone(),
        role: Role::Serving(20),
    };
    let cb = Child {
        group: g2.clone(),
        role: Role::Serving(20),
    };
    let ev = rig.ask(start_seated(&g1, 20, 42, 1));
    assert!(ev.contains(&Event::Launched(ca.clone(), Phase::Started)));
    fs::write(p42.join("1/live-marker"), b"busy").unwrap();
    let ev = rig.ask(start_seated(&g2, 20, 42, 3));
    assert!(ev.contains(&Event::Launched(cb.clone(), Phase::Started)));
    assert!(
        p42.join("1/live-marker").exists(),
        "a leaf a live child works in must stay while it runs"
    );
    assert!(p42.join("3").is_dir());
    rig.ask(Request::Kill(ca.clone()));
    rig.until(|e| ended(e, &ca));
    rig.ask(Request::Acknowledge(ca));
    assert_eq!(
        at(&p42.join("1")),
        None,
        "deferred leaf places/42/1 must be reaped when its live child exits"
    );
    assert!(p42.join("3").is_dir(), "places/42/3 must remain");
    rig.ask(Request::Kill(cb.clone()));
    rig.until(|e| ended(e, &cb));
    rig.ask(Request::Acknowledge(cb));
}

#[test]
fn fork_reaper_drains_the_worker_and_removes_only_attempt_scratch() {
    for (discard, same_birth) in [(false, true), (true, false), (true, true)] {
        reap_directory_birth(discard, same_birth);
    }
}

fn reap_directory_birth(discard: bool, same_birth: bool) {
    use sha2::{Digest, Sha256};
    let mut rig = rig(&[]);
    let name = |c: char| format!("caaaaaaaa{}", c.to_string().repeat(32));
    let source = Child {
        group: Group {
            name: name('b'),
            incarnation: 7,
        },
        role: Role::Serving(1),
    };
    let target = Group {
        name: name('c'),
        incarnation: 8,
    };
    let tag = Sha256::digest(target.name.as_bytes());
    let attempt = Attempt {
        hi: u64::from_le_bytes(tag[..8].try_into().unwrap()),
        lo: u64::from_le_bytes(tag[8..16].try_into().unwrap()),
    };
    let state = rig.dir.path().join("state");
    let forks = state.join("forks");
    let hex = hirsel_core_ids::hex::encode(&attempt.bytes());
    let owned = forks.join(&hex);
    let sibling = forks.join("01010101010101010101010101010101");
    let group = state.join("groups").join(&target.name);
    let capture = state
        .join("scratch")
        .join(format!(
            "{}-7",
            hirsel_core_ids::hex::encode(source.group.name.as_bytes())
        ))
        .join(format!("backup-fork-{hex}"));
    for dir in [&owned, &sibling, &group, &capture] {
        fs::create_dir_all(dir).unwrap();
        fs::write(dir.join("payload"), b"retained").unwrap();
    }
    let mark = ".hirsel-fork-birth";
    fs::write(owned.join(mark), []).unwrap();
    if same_birth {
        fs::hard_link(owned.join(mark), group.join(mark)).unwrap();
    } else {
        fs::write(group.join(mark), []).unwrap();
    }
    let mut scope = vec![0; 104];
    let mut owner = Vec::new();
    for g in [&source.group, &target] {
        owner.extend((g.name.len() as u32).to_le_bytes());
        owner.extend(g.name.as_bytes());
        owner.extend(g.incarnation.to_le_bytes());
    }
    scope[..32].copy_from_slice(&Sha256::digest(owner));
    scope[32..40].copy_from_slice(&2u64.to_le_bytes());
    fs::write(owned.join("scope"), scope).unwrap();
    let lease = fs::File::create(forks.join("worker.lock")).unwrap();
    lease.lock().unwrap();
    let req = Request::ReapFork(
        source.clone(),
        target.clone(),
        attempt,
        2,
        11,
        12,
        false,
        discard,
    );
    assert!(rig.ask(req.clone()).is_empty());
    assert!(capture.join("payload").exists() && owned.join("payload").exists());
    drop(lease);
    let other = Child {
        group: Group {
            name: name('d'),
            incarnation: 7,
        },
        role: Role::Serving(1),
    };
    rig.ask(Request::ReapFork(
        other,
        target.clone(),
        attempt,
        2,
        11,
        12,
        false,
        true,
    ));
    // The following retry must be able to acquire the worker after a refused owner.
    for _ in 0..2 {
        let mut done = rig.ask(req.clone());
        if done.is_empty() {
            done = rig.until(|events| !events.is_empty());
        }
        assert_eq!(
            done,
            [Event::ForkReaped(
                source.clone(),
                target.clone(),
                attempt,
                2
            )]
        );
        assert!(!owned.exists() && !capture.exists());
        assert_eq!(fs::read(sibling.join("payload")).unwrap(), b"retained");
        if discard && same_birth {
            assert!(
                !group.exists(),
                "withdrawn founder still occupies the child name"
            );
        } else {
            assert_eq!(fs::read(group.join("payload")).unwrap(), b"retained");
        }
    }
}

#[test]
fn launcher_restart_keeps_only_the_requested_holder_capture() {
    let attempt = [11; 16];
    let command = HostCommand::CaptureForkDirectory(7, 8, attempt, 4096);
    let response = HostReply::ForkCaptured(attempt, 7, 8, 51);
    let name = format!("backup-fork-{}", hirsel_core_ids::hex::encode(&attempt));
    let mut frame = vec![];
    write_frame(&mut frame, &command).unwrap();
    let mut reply = vec![];
    write_frame(&mut reply, &response).unwrap();
    let octal: String = reply.iter().map(|b| format!("\\{b:03o}")).collect();
    let script = format!(
        r#"head -c {} <&4 > received
mkdir -p "$HIRSEL_SCRATCH/{name}"
printf original > "$HIRSEL_SCRATCH/{name}/bound"
printf '{octal}' >&4
exec cat <&4 > /dev/null"#,
        frame.len()
    );
    let mut rig = rig(&[&script]);
    let state = rig.dir.path().join("state");
    let source = Group {
        name: format!("c{}", "b".repeat(40)),
        incarnation: 7,
    };
    let child = Child {
        group: source.clone(),
        role: Role::Serving(1),
    };
    let _ = rig.ask(Request::Bind(source.clone(), "127.0.0.1:0".into()));
    let Request::Start(mut start) = launch(0, Mode::Serving(1, serve(1, None))) else {
        unreachable!()
    };
    start.group = source.clone();
    rig.ask(Request::Start(start));
    let request = Request::Command(child.clone(), command);
    let accepted = Event::Placed(child.clone(), response);
    let sent = rig.ask(request.clone());
    if !sent.contains(&accepted) {
        rig.until(|events| events.contains(&accepted));
    }
    let scratch = rig.launcher.scratch_of(&source);
    let export = scratch.join(&name);
    let guessed = scratch.join(format!("backup-fork-{}", "cc".repeat(16)));
    fs::create_dir_all(&guessed).unwrap();
    fs::write(guessed.join("bound"), b"not ours").unwrap();
    let peer = source.name.replace('b', "c");
    let foreign = state
        .join("scratch")
        .join(format!(
            "{}-7",
            hirsel_core_ids::hex::encode(peer.as_bytes())
        ))
        .join(&name);
    fs::create_dir_all(&foreign).unwrap();
    fs::write(foreign.join("bound"), b"wrong group").unwrap();

    let saved = state
        .join("forks")
        .join(hirsel_core_ids::hex::encode(&attempt))
        .join("capture");
    assert_eq!(fs::read(saved.join("bound")).unwrap(), b"original");
    assert!(export.is_dir() && !export.join("bound").exists());
    use std::os::unix::fs::MetadataExt;
    assert_ne!(
        fs::metadata(export.join("capture-transferred"))
            .unwrap()
            .ino(),
        fs::metadata(saved.with_file_name("captured-head"))
            .unwrap()
            .ino(),
    );
    // Crash after the exchange, before the final private name was synced.
    fs::rename(&saved, saved.with_file_name("capture-swap")).unwrap();
    // Lose the correlated reply before the Catalog can dispatch RunFork.
    drop(rig.launcher);
    rig.launcher = Launcher::new(&state, Leader, || Ok(images(rig.dir.path(), &[]))).unwrap();
    assert!(!guessed.exists() && !foreign.exists());
    assert_eq!(
        rig.ask(request),
        [Event::Placed(
            child.clone(),
            HostReply::ForkCaptured(attempt, 7, 8, 51)
        )]
    );
    assert_eq!(fs::read(saved.join("bound")).unwrap(), b"original");
    assert_eq!(
        rig.ask(Request::Command(
            child.clone(),
            HostCommand::CaptureForkDirectory(7, 9, attempt, 4096)
        )),
        [Event::Placed(
            child,
            HostReply::ForkRefused(attempt, vec![5])
        )]
    );
}
