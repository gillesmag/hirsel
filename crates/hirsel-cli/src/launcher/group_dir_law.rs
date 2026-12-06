/// Group directories (launch.md "Group directories"; RUNNER-SPEC §14.5 "Removing a
/// group", step 4). No request names a path: over any sequence of `Start`, Store-control
/// `Start`, `StageAssets` and `DeleteStore` for group `g`, with links planted at and beneath
/// `g`'s leaf, group `b`'s directory and a sentinel tree outside `STATE/groups` keep their
/// content; a start over a link at the leaf is refused; every child of `g` holds `g`'s
/// directory, by inode, as its cwd (and a Store-control child as its Store slot too); and
/// `DeleteStore` answers `StoreDeleted` only once nothing is left at the leaf, also when it
/// was gone already. The offline reader that a cold group's backup and a Fleet Bucket copy use
/// opens, by `g`'s name alone, the inode `g`'s children hold, and refuses a link at the leaf.
/// The oracle is inode identity and tree content read through the file system at the
/// spelled-out paths `STATE/groups/{g,b}`.
#[test]
fn group_requests_touch_only_their_own_directory() {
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
    rig.bind();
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

    let leaf = rig.group_dir();
    let groups = leaf.parent().unwrap().to_owned();
    let state_dir = groups.parent().unwrap().to_owned();
    let other = groups.join("b");
    fs::create_dir_all(other.join("log")).unwrap();
    fs::write(other.join("log/0"), b"b's store").unwrap();
    let sentinel = rig.dir.path().join("sentinel");
    fs::create_dir_all(sentinel.join("sub")).unwrap();
    fs::write(sentinel.join("keep"), b"outside").unwrap();
    fs::write(sentinel.join("sub/x"), b"nested").unwrap();
    let (other_tree, sentinel_tree) = (tree(&other), tree(&sentinel));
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
            assert!(
                Instant::now() < end,
                "a child of g never recorded its directory"
            );
            rig.launcher.turn(Duration::from_millis(20)).unwrap();
        }
        records(rig)
    };

    #[derive(Clone, Copy, PartialEq, Debug)]
    enum Leaf {
        Absent,
        Link,
        Dir,
    }
    let mut generation = 0;
    for seed in [1u64, 7, 42] {
        let mut rng = seed;
        let mut state = match fs::symlink_metadata(&leaf) {
            Err(_) => Leaf::Absent,
            Ok(m) if m.file_type().is_symlink() => Leaf::Link,
            Ok(_) => Leaf::Dir,
        };
        for _ in 0..10 {
            rng = rng
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            generation += 1;
            let op = (rng >> 33) % 5;
            match op {
                // Plant links: at the leaf when it is free, else beneath it, aimed at the
                // sentinel and at b's directory.
                0 => match state {
                    Leaf::Absent => {
                        symlink(&sentinel, &leaf).unwrap();
                        state = Leaf::Link;
                    }
                    Leaf::Link => {}
                    Leaf::Dir => {
                        let _ = fs::remove_file(leaf.join("escape"));
                        let _ = fs::remove_file(leaf.join("b"));
                        symlink(&sentinel, leaf.join("escape")).unwrap();
                        symlink(&other, leaf.join("b")).unwrap();
                    }
                },
                // A serving start, or a Store-control start.
                1 | 2 => {
                    let (child, request, lines) = if op == 1 {
                        (
                            serving(generation),
                            launch(0, Mode::Serving(generation, serve(0, None))),
                            1,
                        )
                    } else {
                        let control = StoreControl {
                            activation: 5,
                            store: (11, 12),
                            binding: [4; 32],
                            allowance: 32 << 20,
                            n_place: 1 << 16,
                            witness: None,
                        };
                        let request = Request::Start(Launch {
                            group: group(),
                            assembly: vec![0; 32],
                            args: Vec::new(),
                            mode: Mode::StoreControl(generation, control),
                            recording: None,
                            assets: None,
                        });
                        (role(Role::StoreControl(generation)), request, 2)
                    };
                    let before = records(&rig).len();
                    let events = rig.ask(request);
                    if state == Leaf::Link {
                        assert!(
                            events
                                .iter()
                                .any(|e| matches!(e, Event::Refused(c, _) if *c == child)),
                            "a start over a link at the leaf: {events:?}"
                        );
                        rig.launcher.turn(Duration::from_millis(50)).unwrap();
                        assert_eq!(records(&rig).len(), before, "a child ran over the link");
                    } else {
                        assert!(
                            events.contains(&Event::Launched(child.clone(), Phase::Started)),
                            "{events:?}"
                        );
                        let got = await_records(&mut rig, before + lines);
                        let meta = fs::symlink_metadata(&leaf).unwrap();
                        assert!(meta.is_dir());
                        let want = format!("{} {}", meta.dev(), meta.ino());
                        assert!(
                            got[before..].iter().all(|line| *line == want),
                            "{got:?} vs {want}"
                        );
                        state = Leaf::Dir;
                        if op == 1 {
                            rig.ask(Request::Kill(child.clone()));
                        }
                        rig.until(|events| ended(events, &child));
                        rig.ask(Request::Acknowledge(child));
                    }
                }
                3 => {
                    let ino = fs::symlink_metadata(&leaf).ok().map(|m| m.ino());
                    rig.ask(Request::StageAssets(
                        group(),
                        attempt(generation),
                        vec!["web".into()],
                        Vec::new(),
                        10_000,
                    ));
                    assert_eq!(fs::symlink_metadata(&leaf).ok().map(|m| m.ino()), ino);
                }
                _ => {
                    rig.ask(Request::DeleteStore("g".into()));
                    assert_eq!(
                        rig.until(|e| !e.is_empty()),
                        [Event::StoreDeleted("g".into())]
                    );
                    assert!(
                        fs::symlink_metadata(&leaf).is_err(),
                        "{state:?} left at the leaf"
                    );
                    state = Leaf::Absent;
                }
            }
            assert_eq!(
                tree(&other),
                other_tree,
                "b's directory changed after op {op}"
            );
            assert_eq!(
                tree(&sentinel),
                sentinel_tree,
                "the sentinel changed after op {op}"
            );
            let offline = super::group_dir::open_existing(&state_dir, "g")
                .map(|dir| (dir.metadata().unwrap().dev(), dir.metadata().unwrap().ino()));
            match state {
                Leaf::Dir => {
                    let meta = fs::symlink_metadata(&leaf).unwrap();
                    assert_eq!(offline.unwrap(), (meta.dev(), meta.ino()));
                }
                Leaf::Link | Leaf::Absent => {
                    assert!(offline.is_err(), "{state:?} opened as {offline:?}");
                }
            }
        }
    }
}
