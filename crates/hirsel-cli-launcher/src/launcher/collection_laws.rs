/// `collect_reservation_handoff` (launch.md "Collect"): a reservation released between
/// `CollectBegin` and the root read keeps its objects through that collection and ends
/// after it; a new session drops a fence without removing anything.
#[test]
fn collect_reservation_handoff() {
    let mut rig = rig(&[]);
    let objects = rig.launcher.objects.images.objects.clone();
    let name = |n: u8| [n; 32];
    let exists = |n: u8| objects.join(hex::encode(&name(n))).exists();
    for n in [1, 2, 3] {
        fs::write(objects.join(hex::encode(&name(n))), b"object").unwrap();
    }
    // 1 is a root, 2 is reserved by the deploy attempt, 3 is garbage.
    rig.launcher.reserve(attempt(5), BTreeSet::from([name(2)]));
    let roots = Request::Collect(vec![name(1).to_vec()]);
    let mut settings = crate::launch_settings::Assignments::default();
    settings.insert("host.gc.interval=1").unwrap();
    let faster = crate::launch_settings::HostPolicy::resolve(&mut settings, None).unwrap();
    assert_eq!(faster.interval, 1);
    assert!(faster.interval < crate::launch_settings::HostPolicy::default().interval);
    // Each tick at the shorter interval takes a fresh fence. Only garbage is collected.
    for seconds in [faster.interval, 2 * faster.interval] {
        assert_eq!(rig.ask(Request::CollectBegin), [Event::Fenced]);
        let removed = u64::from(seconds == faster.interval);
        assert_eq!(rig.ask(roots.clone()), [Event::Collected(removed)]);
        assert!(exists(1) && exists(2) && !exists(3));
    }
    assert_eq!(rig.ask(Request::CollectBegin), [Event::Fenced]);
    assert!(rig.ask(Request::Release(attempt(5))).is_empty());
    assert_eq!(rig.ask(roots.clone()), [Event::Collected(0)]);
    assert!(exists(1) && exists(2) && !exists(3));

    // The release took effect when the fence ended: the next collection removes 2.
    rig.ask(Request::CollectBegin);
    assert_eq!(rig.ask(roots), [Event::Collected(1)]);
    assert!(exists(1) && !exists(2));

    // Hello drops a fence; a Collect outside a fence removes nothing.
    rig.ask(Request::CollectBegin);
    assert!(matches!(
        &rig.ask(Request::Hello)[..],
        [Event::Inventory(..)]
    ));
    assert_eq!(rig.ask(Request::Collect(vec![])), [Event::Collected(0)]);
    assert!(exists(1));

    // A host that cannot read its roots aborts: nothing is removed, the fence ends at
    // once, and the release it deferred applies, so the next collection removes 4.
    fs::write(objects.join(hex::encode(&name(4))), b"object").unwrap();
    rig.launcher.reserve(attempt(6), BTreeSet::from([name(4)]));
    rig.ask(Request::CollectBegin);
    assert!(rig.ask(Request::Release(attempt(6))).is_empty());
    assert_eq!(rig.ask(Request::CollectAbort), [Event::Collected(0)]);
    assert!(exists(1) && exists(4));
    rig.ask(Request::CollectBegin);
    assert_eq!(
        rig.ask(Request::Collect(vec![name(1).to_vec()])),
        [Event::Collected(1)]
    );
    assert!(exists(1) && !exists(4));
}

/// A sweep that fails on I/O answers `CollectFailed`, never a clean `Collected(0)`, and
/// still ends its fence: the next collection runs.
#[test]
fn a_failed_sweep_is_reported_and_ends_its_fence() {
    let mut rig = rig(&[]);
    let objects = rig.launcher.objects.images.objects.clone();
    let garbage = objects.join(hex::encode(&[7u8; 32]));
    fs::write(&garbage, b"object").unwrap();
    let aside = objects.with_extension("aside");
    fs::rename(&objects, &aside).unwrap();
    fs::write(&objects, b"not a directory").unwrap();
    assert_eq!(rig.ask(Request::CollectBegin), [Event::Fenced]);
    assert_eq!(rig.ask(Request::Collect(vec![])), [Event::CollectFailed]);
    fs::remove_file(&objects).unwrap();
    fs::rename(&aside, &objects).unwrap();
    assert_eq!(rig.ask(Request::CollectBegin), [Event::Fenced]);
    assert_eq!(rig.ask(Request::Collect(vec![])), [Event::Collected(1)]);
    assert!(!garbage.exists());
}

/// `launcher_code_collection` (launch.md "The launcher"): a collection keeps each code
/// object a kept assembly's recipe lists and each object an admission in flight reserved,
/// and removes old, unrooted objects. A fresh publication still admits after collection.
#[test]
fn code_collection_keeps_reached_reserved_and_freshly_published_objects() {
    use super::stores::Stores;
    use hirsel_core_driver::code_admission::ObjectKey;
    use hirsel_core_driver::code_store::{CodeStore, ObjectKind};
    use hirsel_core_driver::test_fixtures::admission::{Fixture, limits};
    use hirsel_core_ids::{ContentHash, DefPath};
    use hirsel_core_ir::Identity;
    use hirsel_core_ir::release_recipe::{Backend, BodyRef, Launch, Recipe};

    let dir = tempfile::tempdir().unwrap();
    let state = dir.path();
    let stores = Stores::open(
        hirsel_compiler_id::IDENTITY,
        state,
        std::time::Duration::from_secs(86400),
    )
    .unwrap();
    let code = CodeStore::new(state.join("code"));
    let put = |kind, bytes: &[u8]| code.put(kind, bytes).unwrap();
    let kept_group = put(ObjectKind::Group, b"listed group");
    let body = put(ObjectKind::Body, b"listed body");
    let annex = put(ObjectKind::Annex, b"listed annex");
    let reserved = put(ObjectKind::Body, b"reserved body");
    let garbage = put(ObjectKind::Body, b"unlisted body");
    let fixture = Fixture::leaf();
    let fresh_group = fixture.recipe.groups[0];
    let fresh_body = fixture.recipe.bodies[0].body;
    let fresh_annex = fixture.recipe.bodies[0].annex;
    fixture.publish_object(&code, ObjectKind::Body, fresh_body);
    let recipe = |groups, bodies| Recipe {
        exports: fixture.recipe.exports.clone(),
        groups,
        inline_groups: vec![],
        packs: vec![],
        bodies,
        foreign_modules: vec![],
        foreign_archives: vec![],
        toolchain: vec![],
        prepared: vec![],
        sources: Vec::new(),
        values: vec![],
        launch: Launch {
            backend: Backend::Cranelift,
            target: "x86_64-unknown-linux-gnu".into(),
            root_limit: 1 << 20,
            n_place: 1 << 16,
            exit_status: true,
            sizing: None,
            grants: vec![],
        },
    };
    let kept = put(
        ObjectKind::Recipe,
        &recipe(vec![kept_group], vec![BodyRef::loose(body, annex)]).encode(),
    );
    let dropped = put(ObjectKind::Recipe, &recipe(vec![], vec![]).encode());
    let assemble = |recipe: hirsel_core_ir::release_recipe::ObjectRef, image: &[u8]| {
        let record = hirsel_core_driver::AssemblyRecord::new(
            recipe,
            ContentHash([0; 32]),
            ContentHash::default(),
            hirsel_core_driver::code_admission::limits::control_limits().decoded_bytes as u64,
            image,
            false,
        );
        stores
            .records()
            .put_assembly(
                &record,
                super::objects::AssembledArtifact::Executable(image),
            )
            .unwrap();
        record
    };
    let live = assemble(kept, b"kept image");
    let old = assemble(dropped, b"dropped image");
    // Everything so far was published two days ago.
    let long_ago = std::time::SystemTime::now() - std::time::Duration::from_secs(48 * 3600);
    for kind in std::fs::read_dir(state.join("code")).unwrap() {
        for object in std::fs::read_dir(kind.unwrap().path()).unwrap() {
            let file = std::fs::File::open(object.unwrap().path()).unwrap();
            file.set_modified(long_ago).unwrap();
        }
    }
    // An operator publishes a recipe now and admits it after the collection below: no
    // root names it yet, and it shares a body an old publication already stored.
    fixture.publish_object(&code, ObjectKind::Group, fresh_group);
    fixture.publish_object(&code, ObjectKind::Body, fresh_body);
    fixture.publish_object(&code, ObjectKind::Annex, fresh_annex);
    let published = put(ObjectKind::Recipe, &fixture.recipe.encode());

    let reserved_key = ObjectKey {
        kind: ObjectKind::Body,
        hash: reserved.hash,
    };
    let admission = super::Admission::open(
        hirsel_compiler_id::IDENTITY,
        state,
        stores.records(),
        limits(),
        1 << 20,
        Default::default(),
    )
    .unwrap();
    let removed = admission
        .under_collection(|held| {
            stores.collect(
                &BTreeSet::from([live.identity.0]),
                &|key| key == reserved_key || held(key),
                &mut || {},
            )
        })
        .unwrap();
    let held = |kind, hash| code.path(kind, hash).exists();
    for (kind, object) in [
        (ObjectKind::Recipe, kept),
        (ObjectKind::Group, kept_group),
        (ObjectKind::Body, body),
        (ObjectKind::Annex, annex),
        (ObjectKind::Body, reserved),
        (ObjectKind::Recipe, published),
        (ObjectKind::Group, fresh_group),
        (ObjectKind::Body, fresh_body),
        (ObjectKind::Annex, fresh_annex),
    ] {
        assert!(held(kind, object.hash), "{kind:?} removed");
    }
    assert!(!held(ObjectKind::Body, garbage.hash) && !held(ObjectKind::Recipe, dropped.hash));
    assert!(stores.records().assembly(live.identity).is_ok());
    assert!(stores.records().assembly(old.identity).is_err());
    assert_eq!(removed, 4);

    let launcher = Launcher::new(state, Leader, || Ok(stores)).unwrap();
    let mut rig = Rig { dir, launcher };
    rig.launcher.admit_with(admission).unwrap();
    rig.bind();
    let a = attempt(1);
    rig.ask(Request::Admit(
        group(),
        a,
        Input::Publication(published.hash.0.to_vec()),
        Approvals::default(),
        super::admit::fixture_deadline_ms(),
    ));
    let answered = rig.until(|events| {
        events
            .iter()
            .any(|e| matches!(e, Event::Admitted(..) | Event::AdmissionFailed(..)))
    });
    assert!(
        matches!(answered.as_slice(), [Event::Admitted(candidate, root, ..)]
            if *candidate == a && root == &published.hash.0),
        "fresh publication failed admission after collection: {answered:?}"
    );
    rig.ask(Request::Release(a));
}
#[test]
fn collection_allows_only_the_adjacent_bind_and_joins_before_session_replacement() {
    use super::{bind_control, objects::AssembledArtifact, stores::Stores};
    use hirsel_core_driver::{AssemblyRecord, code_admission::ObjectKey};
    use hirsel_core_ids::ContentHash;
    use std::{cell::RefCell, sync::mpsc};

    struct PausedSweep {
        stores: Stores,
        pause: RefCell<Option<(mpsc::Sender<()>, mpsc::Receiver<()>, mpsc::Receiver<()>)>>,
    }

    impl Images for PausedSweep {
        fn resolve(&self, assembly: [u8; 32]) -> Result<Image, String> {
            self.stores.resolve(assembly)
        }

        fn for_image(&self, digest: [u8; 32]) -> Result<Image, String> {
            self.stores.for_image(digest)
        }

        fn collect(
            &self,
            keep: &BTreeSet<[u8; 32]>,
            reserved: &dyn Fn(ObjectKey) -> bool,
            checkpoint: &mut dyn FnMut(),
        ) -> std::io::Result<u64> {
            if let Some((began, bind_written, allow_delete)) = self.pause.borrow_mut().take() {
                began.send(()).unwrap();
                bind_written.recv_timeout(Duration::from_secs(2)).unwrap();
                checkpoint();
                allow_delete.recv_timeout(Duration::from_secs(2)).unwrap();
            }
            self.stores.collect(keep, reserved, checkpoint)
        }
    }

    let dir = tempfile::tempdir().unwrap();
    let state = super::private_dir(dir.path().join("state")).unwrap();
    let stores = Stores::open(hirsel_compiler_id::IDENTITY, &state, Duration::ZERO).unwrap();
    let records = stores.records();
    let put = |bytes: &[u8]| {
        let record = AssemblyRecord::new_packed(
            hirsel_core_ir::release_recipe::ObjectRef {
                hash: ContentHash([1; 32]),
                len: 0,
            },
            ContentHash([8; 32]),
            hirsel_core_driver::code_admission::limits::control_limits().decoded_bytes as u64,
            bytes,
        );
        records
            .put_assembly(&record, AssembledArtifact::Packed(bytes))
            .unwrap();
        record
    };
    let old = put(b"obsolete assembly");
    let mut launcher = Launcher::new(&state, Leader, || {
        Ok(PausedSweep {
            stores,
            pause: RefCell::default(),
        })
    })
    .unwrap();
    let socket = state.join("control");
    launcher.listen(bind_control(&socket).unwrap()).unwrap();
    let connect = || {
        let peer = UnixStream::connect(&socket).unwrap();
        peer.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        peer
    };
    let mut peer = connect();
    launcher.turn(Duration::ZERO).unwrap();
    let bind = Request::Bind(group(), String::new());
    let bound = Event::Bound(group(), String::new());
    write_requests(&mut peer, &[bind.clone(), Request::CollectBegin]);
    launcher.turn(Duration::ZERO).unwrap();
    assert_eq!(read_event(&mut peer), bound);
    assert_eq!(read_event(&mut peer), Event::Fenced);

    // Start can only perform its image lookup once the requested sweep removes it.
    let start = Request::Start(Launch {
        group: group(),
        assembly: old.identity.0.to_vec(),
        args: vec!["app".into()],
        mode: Mode::Serving(1, serve(1, None)),
        recording: None,
        assets: None,
        place: None,
        seat: None,
        memory: None,
    });
    write_requests(&mut peer, &[Request::Collect(vec![]), start, bind.clone()]);
    launcher.turn(Duration::ZERO).unwrap();
    assert_eq!(read_event(&mut peer), Event::Collected(2));
    assert!(
        matches!(read_event(&mut peer), Event::Refused(child, Refusal::Image(_)) if child == serving(1))
    );
    assert_eq!(read_event(&mut peer), bound);

    let abandoned = put(b"another obsolete assembly");
    write_requests(&mut peer, &[Request::CollectBegin]);
    launcher.turn(Duration::ZERO).unwrap();
    assert_eq!(read_event(&mut peer), Event::Fenced);
    let (begin, began) = mpsc::channel();
    let (wrote, written) = mpsc::channel();
    let (resume, resumed) = mpsc::channel();
    *launcher.objects.images.pause.borrow_mut() = Some((begin, written, resumed));
    write_requests(&mut peer, &[Request::Collect(vec![])]);
    let mut successor = std::thread::scope(|scope| {
        let path = records.module_path(abandoned.identity);
        let successor = scope.spawn(move || {
            began.recv_timeout(Duration::from_secs(2)).unwrap();
            let conflict = Group {
                incarnation: 2,
                ..group()
            };
            write_requests(&mut peer, &[Request::Bind(conflict.clone(), String::new())]);
            wrote.send(()).unwrap();
            assert!(matches!(read_event(&mut peer), Event::BindFailed(g, _) if g == conflict));
            assert!(path.exists());
            drop(peer);
            let mut successor = connect();
            write_requests(
                &mut successor,
                &[Request::Hello, Request::Collect(vec![]), bind],
            );
            resume.send(()).unwrap();
            successor
        });
        launcher.turn(Duration::ZERO).unwrap();
        successor.join().unwrap()
    });
    assert!(!records.module_path(abandoned.identity).exists());
    launcher.turn(Duration::ZERO).unwrap();
    assert!(matches!(read_event(&mut successor), Event::Inventory(..)));
    assert_eq!(read_event(&mut successor), Event::Collected(0));
    assert_eq!(read_event(&mut successor), bound);
}

/// Write `requests` to the control socket in one write.
fn write_requests(peer: &mut UnixStream, requests: &[Request]) {
    use std::io::Write as _;
    let mut bytes = Vec::new();
    for request in requests {
        write_frame(&mut bytes, request).unwrap();
    }
    peer.write_all(&bytes).unwrap();
}

/// The next event the launcher wrote to the control socket.
fn read_event(peer: &mut UnixStream) -> Event {
    use std::io::Read as _;
    let mut length = [0; 4];
    peer.read_exact(&mut length).unwrap();
    let mut body = vec![0; u32::from_le_bytes(length) as usize];
    peer.read_exact(&mut body).unwrap();
    Event::decode(&body).unwrap()
}

/// A Bind that arrives once the sweep has begun is answered between the asset sweep's
/// deletions, before the collection ends, though the record sweep never checkpoints
/// (launch.md "Collect").
#[test]
fn a_bind_during_the_sweep_is_answered_before_the_asset_sweep_ends() {
    use hirsel_core_driver::code_admission::ObjectKey;
    use std::{cell::RefCell, sync::mpsc};

    /// The default images, whose record sweep never checkpoints, held at its start until
    /// the peer has written its Bind.
    struct Gated {
        scripts: Scripts,
        gate: RefCell<Option<(mpsc::Sender<()>, mpsc::Receiver<()>)>>,
    }

    impl Images for Gated {
        fn resolve(&self, assembly: [u8; 32]) -> Result<Image, String> {
            self.scripts.resolve(assembly)
        }

        fn for_image(&self, digest: [u8; 32]) -> Result<Image, String> {
            self.scripts.for_image(digest)
        }

        fn collect(
            &self,
            keep: &BTreeSet<[u8; 32]>,
            reserved: &dyn Fn(ObjectKey) -> bool,
            checkpoint: &mut dyn FnMut(),
        ) -> std::io::Result<u64> {
            if let Some((began, written)) = self.gate.borrow_mut().take() {
                began.send(()).unwrap();
                written.recv_timeout(Duration::from_secs(2)).unwrap();
            }
            self.scripts.collect(keep, reserved, checkpoint)
        }
    }

    let dir = tempfile::tempdir().unwrap();
    let state = super::private_dir(dir.path().join("state")).unwrap();
    let launcher = Launcher::new(&state, Leader, || {
        Ok(Gated {
            scripts: images(dir.path(), &[]),
            gate: RefCell::default(),
        })
    })
    .unwrap();
    let mut rig = Rig { dir, launcher };
    let generation = stage_assets(&mut rig, 1, &[("web/page.txt", b"page")]);
    let staged = state
        .join("assets/generations")
        .join(hex::encode(&generation));
    let socket = state.join("control");
    rig.launcher
        .listen(super::bind_control(&socket).unwrap())
        .unwrap();
    let mut peer = UnixStream::connect(&socket).unwrap();
    peer.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
    rig.launcher.turn(Duration::ZERO).unwrap();
    write_requests(&mut peer, &[Request::CollectBegin]);
    rig.launcher.turn(Duration::ZERO).unwrap();
    assert_eq!(read_event(&mut peer), Event::Fenced);

    let (began, begun) = mpsc::channel();
    let (wrote, written) = mpsc::channel();
    *rig.launcher.objects.images.gate.borrow_mut() = Some((began, written));
    write_requests(&mut peer, &[Request::Collect(vec![])]);
    std::thread::scope(|scope| {
        let peer = &mut peer;
        let answers = scope.spawn(move || {
            begun.recv_timeout(Duration::from_secs(2)).unwrap();
            write_requests(peer, &[Request::Bind(group(), String::new())]);
            wrote.send(()).unwrap();
            read_event(peer)
        });
        rig.launcher.turn(Duration::ZERO).unwrap();
        assert_eq!(
            answers.join().unwrap(),
            Event::Bound(group(), String::new()),
            "the Bind waited for the whole asset sweep"
        );
    });
    let collected = read_event(&mut peer);
    assert!(
        matches!(collected, Event::Collected(n) if n > 0),
        "{collected:?}"
    );
    assert!(!staged.exists(), "the asset sweep removed nothing");
}

/// Stage `files` as attempt `n`, sending each blob the launcher asks for, and answer the
/// generation's digest.
fn stage_assets<I: Images>(rig: &mut Rig<I>, n: u64, files: &[(&str, &[u8])]) -> Vec<u8> {
    use sha2::Digest as _;
    let digest = |body: &[u8]| sha2::Sha256::digest(body).to_vec();
    let mut manifest: Vec<ManifestFile> = files
        .iter()
        .map(|(path, body)| ManifestFile {
            path: (*path).into(),
            digest: digest(body),
            len: body.len() as u64,
        })
        .collect();
    manifest.sort_by(|a, b| a.path.cmp(&b.path));
    let staging = attempt(n);
    let roots = vec!["web".to_owned()];
    let needed = rig.ask(Request::StageAssets(
        group(),
        staging,
        roots,
        manifest,
        10_000,
    ));
    let mut bytes = Vec::new();
    for event in needed {
        let Event::AssetsNeed(a, digests, _) = event else {
            panic!("staging answered {event:?}")
        };
        assert_eq!(a, staging);
        for want in digests {
            let (_, body) = files.iter().find(|(_, b)| digest(b) == want).unwrap();
            bytes.extend_from_slice(body);
        }
    }
    if !bytes.is_empty() {
        assert!(rig.ask(Request::StageAssetsData(staging, bytes)).is_empty());
    }
    match &rig.ask(Request::StageAssetsEnd(staging))[..] {
        [Event::AssetsStaged(a, generation)] if *a == staging => generation.clone(),
        other => panic!("expected AssetsStaged, got {other:?}"),
    }
}

/// Every entry beneath `dir`, relative to it.
fn entries_under(dir: &Path) -> BTreeSet<String> {
    fn walk(dir: &Path, rel: &str, out: &mut BTreeSet<String>) {
        for entry in fs::read_dir(dir).unwrap() {
            let entry = entry.unwrap();
            let name = format!("{rel}{}", entry.file_name().to_str().unwrap());
            if entry.file_type().unwrap().is_dir() {
                walk(&entry.path(), &format!("{name}/"), out);
            }
            out.insert(name);
        }
    }
    let mut out = BTreeSet::new();
    walk(dir, "", &mut out);
    out
}

/// An asset collection keeps the generations the root set names and those staged since the
/// fence, with every blob a kept generation was copied from, and removes every other
/// generation, blob, stage and blob temporary, whatever kind of entry holds the name. Once
/// nothing is kept, nothing but the two asset directories is left (launch.md "Collect").
#[test]
fn asset_collection_keeps_what_the_roots_and_fence_name_and_removes_the_rest() {
    let mut rig = rig(&[]);
    let assets = rig.dir.path().join("state/assets");
    let blob = |body: &[u8]| {
        use sha2::Digest as _;
        assets
            .join("blobs")
            .join(hex::encode(&sha2::Sha256::digest(body)))
    };
    let generation = |digest: &[u8]| assets.join("generations").join(hex::encode(digest));
    let rooted = stage_assets(
        &mut rig,
        1,
        &[("web/shared.txt", b"shared"), ("web/one.txt", b"one")],
    );
    let unrooted = stage_assets(
        &mut rig,
        2,
        &[("web/shared.txt", b"shared"), ("web/two.txt", b"two")],
    );
    // What a launcher that stopped mid-staging leaves.
    let stage = assets.join("generations/.stage-00000000000000090000000000000009");
    fs::create_dir_all(stage.join("tree/web")).unwrap();
    let part = assets.join("blobs/.part-00000000000000090000000000000009-0");
    fs::write(&part, b"half").unwrap();
    // Entries under a digest's name that are no generation and no blob.
    let stray = assets.join("generations").join("ab".repeat(32));
    fs::write(&stray, b"not a generation").unwrap();
    let stray_blob = assets.join("blobs").join("cd".repeat(32));
    fs::create_dir_all(stray_blob.join("x")).unwrap();

    assert_eq!(rig.ask(Request::CollectBegin), [Event::Fenced]);
    let fresh = stage_assets(&mut rig, 3, &[("web/fresh.txt", b"fresh")]);
    let roots = Request::Collect(vec![rooted.clone()]);
    assert!(matches!(&rig.ask(roots)[..], [Event::Collected(_)]));
    assert!(generation(&rooted).is_dir() && generation(&fresh).is_dir());
    assert!(
        !generation(&unrooted).exists(),
        "an unrooted generation stayed"
    );
    assert!(blob(b"shared").exists() && blob(b"one").exists() && blob(b"fresh").exists());
    assert!(
        !blob(b"two").exists(),
        "a blob only a removed generation names stayed"
    );
    assert!(
        !stage.exists() && !part.exists(),
        "a dead launcher's debris stayed"
    );
    assert!(
        !stray.exists() && !stray_blob.exists(),
        "a file named as a generation or a directory named as a blob stayed"
    );
    drop(super::assets::open_tree(&rig.dir.path().join("state"), &rooted).unwrap());
    let kept = generation(&rooted).join("tree/web/one.txt");
    assert_eq!(fs::read(kept).unwrap(), b"one");

    // The fresh generation is not fresh past the next fence.
    assert_eq!(rig.ask(Request::CollectBegin), [Event::Fenced]);
    assert!(matches!(
        &rig.ask(Request::Collect(vec![]))[..],
        [Event::Collected(_)]
    ));
    assert_eq!(
        entries_under(&assets),
        BTreeSet::from(["blobs".to_owned(), "generations".to_owned()]),
        "a collection that keeps nothing left something under assets"
    );
}

/// A dedicated child reads its generation through the tree it was handed, and a
/// collection keeps that generation while the child runs and removes it once it ends.
#[test]
fn a_dedicated_child_reads_its_tree_and_keeps_its_generation_while_held() {
    let mut rig = rig(&["cat /dev/fd/$HIRSEL_ASSETS/web/page.txt > asset-read\nexec sleep 30"]);
    let work = rig.work();
    rig.bind();
    let digest = stage_assets(&mut rig, 1, &[("web/page.txt", b"page")]);
    let held = rig
        .dir
        .path()
        .join("state/assets/generations")
        .join(hex::encode(&digest));
    let Request::Start(mut start) = launch(0, Mode::Serving(3, serve(0, None))) else {
        unreachable!("launch builds a Start")
    };
    start.assets = Some(digest);
    rig.ask(Request::Start(start));
    let read = work.join("asset-read");
    let end = Instant::now() + Duration::from_secs(10);
    while fs::read(&read).map_or(true, |bytes| bytes.is_empty()) {
        assert!(Instant::now() < end, "the child never read its tree");
        rig.launcher.turn(Duration::from_millis(20)).unwrap();
    }
    assert_eq!(fs::read(&read).unwrap(), b"page");

    assert_eq!(rig.ask(Request::CollectBegin), [Event::Fenced]);
    rig.ask(Request::Collect(vec![]));
    assert!(
        held.is_dir(),
        "a collection removed a running child's generation"
    );
    rig.ask(Request::Kill(serving(3)));
    rig.until(|e| ended(e, &serving(3)));
    assert_eq!(rig.ask(Request::CollectBegin), [Event::Fenced]);
    let collected = rig.ask(Request::Collect(vec![]));
    assert!(
        !held.exists(),
        "a collection kept an ended child's generation: {collected:?}, linked {:?}",
        rig.launcher.supervisor.linked_generations()
    );
}

/// A preparing child binds the program's grants but serves nothing: a Prepare naming a staged
/// generation is handed no tree (launch.md "Child modes", the services table).
#[test]
fn a_preparing_child_takes_no_tree() {
    let mut rig = rig(&["echo \"${HIRSEL_ASSETS-none}\" > asset-slot"]);
    let work = rig.work();
    rig.bind();
    let digest = stage_assets(&mut rig, 1, &[("web/page.txt", b"page")]);
    let prepare = Mode::Prepare(attempt(2), "export-2".into(), Vec::new());
    let Request::Start(mut start) = launch(0, prepare) else {
        unreachable!("launch builds a Start")
    };
    start.assets = Some(digest);
    rig.ask(Request::Start(start));
    let preparing = role(Role::Prepare(attempt(2)));
    rig.until(|e| ended(e, &preparing));
    assert_eq!(fs::read(work.join("asset-slot")).unwrap(), b"none\n");
}

/// A seated serving start waiting on its journal decision keeps the generation it will start
/// with: no supervisor map holds it until its slot is granted (launch.md "Collect").
#[test]
fn a_start_waiting_on_its_journal_decision_keeps_its_generation() {
    let mut rig = rig(&[]);
    let digest = stage_assets(&mut rig, 1, &[("web/page.txt", b"page")]);
    let held = rig
        .dir
        .path()
        .join("state/assets/generations")
        .join(hex::encode(&digest));
    let Request::Start(mut start) = launch(0, Mode::Serving(3, serve(0, None))) else {
        unreachable!("launch builds a Start")
    };
    start.assets = Some(digest);
    let program = super::supervision::ChildProgram::StoreControl;
    rig.launcher.journal.queue_for_law(start, program);

    assert_eq!(rig.ask(Request::CollectBegin), [Event::Fenced]);
    rig.ask(Request::Collect(vec![]));
    assert!(
        held.is_dir(),
        "a collection removed the generation of a start waiting on its journal decision"
    );
    let released = rig.launcher.journal.on_hello();
    assert_eq!(released, [serving(3)]);
    assert_eq!(rig.ask(Request::CollectBegin), [Event::Fenced]);
    rig.ask(Request::Collect(vec![]));
    assert!(
        !held.exists(),
        "a collection kept the generation of a start the journal released"
    );
}
