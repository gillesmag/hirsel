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
    let assemble = |recipe: ContentHash, image: &[u8]| {
        let record = hirsel_core_driver::AssemblyRecord::new(
            recipe,
            ContentHash([0; 32]),
            ContentHash::default(),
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
    let live = assemble(kept.hash, b"kept image");
    let old = assemble(dropped.hash, b"dropped image");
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
            stores.collect(&BTreeSet::from([live.identity.0]), &|key| {
                key == reserved_key || held(key)
            })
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
