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
/// - the offline reader that a cold group's backup and a Fleet Bucket copy use opens the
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
