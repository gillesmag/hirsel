mod bruteforce;
mod test_dependencies;

#[test]
fn package_topics_validate_and_do_not_enter_canonical_content() {
    use super::*;
    use crate::package_manifest::Manifest;
    use std::fs;

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("hirsel.hcfg");
    let manifest = |fields: &str| {
        format!(
            "pkg_v1.Package(name: \"fixture.test/demo\", version: \"1.0.0\", min_hirsel: \"0.6.0\", \
             charge: ChargeV1, sources: [(\"demo.hirsel\", \"demo\")], dependencies: [], {fields})"
        )
    };
    for (topics, expected) in [
        (r#"Some(["bad_slug"])"#, "topics must match"),
        (r#"Some(["Sql"])"#, "topics must match"),
        (r#"Some(["a"])"#, "topics must match"),
        (
            r#"Some(["aa", "bb", "cc", "dd", "ee", "ff"])"#,
            "at most five topics",
        ),
    ] {
        let text = manifest(&format!("topics: {topics}"));
        let error = Manifest::parse(text.as_bytes(), &path)
            .err()
            .expect("invalid topics");
        assert!(error.contains(expected), "{text}\n{error}");
    }

    fs::write(
        dir.path().join("demo.hirsel"),
        "pub fn answer() -> u64 { 42u64 }\n",
    )
    .unwrap();
    let store = PackageSources::new(Some(dir.path().join("store"))).unwrap();
    let id = Id {
        name: "fixture.test/demo".into(),
        major: 1,
    };
    let pack = |fields: &str| {
        fs::write(&path, manifest(fields)).unwrap();
        let workspace = Workspace::discover(dir.path()).unwrap().unwrap();
        let mut resolution = Resolution::resolve_pack(workspace, store.clone(), true, &id).unwrap();
        let (_, archive) = resolution.make_archive(&id).unwrap();
        (archive.head, archive.entries[&archive.head].encoded.clone())
    };
    let topics = r#"topics: Some(["sql", "db-2", "ab", "abcdefghijklmnopqrstuvwx", "cache"])"#;
    let parsed = Manifest::parse(manifest(topics).as_bytes(), &path).unwrap();
    assert_eq!(
        parsed.package.unwrap().topics.unwrap(),
        ["sql", "db-2", "ab", "abcdefghijklmnopqrstuvwx", "cache"],
    );
    assert_eq!(pack(""), pack(topics));
}

#[test]
fn minimum_covers_a_transitive_selected_floor_not_just_its_tested_root() {
    use super::*;
    use crate::package_content::Content;
    use hirsel_core_ids::hirsel_version::Core;
    use std::fs;

    let scratch = tempfile::tempdir().unwrap();
    let path = scratch.path().join("hirsel.hcfg");
    let store = PackageSources::new(Some(scratch.path().join("store"))).unwrap();
    let base = Core::new(0, 5, 0);
    let high = Core::new(0, 5, 1);
    let install = |name: &str, version: &str, min_hirsel, bindings| {
        let content = Content {
            assets: Default::default(),
            comptime: Default::default(),
            id: Id {
                name: name.into(),
                major: 1,
            },
            version: Version::parse(version).unwrap(),
            min_hirsel,
            bindings,
            files: BTreeMap::from([(
                "main.hirsel".into(),
                crate::package_content::Source {
                    module: vec!["main".into()],
                    bytes: "pub fn value() -> u64 { 0u64 }\n".into(),
                },
            )]),
            foreign: BTreeMap::new(),
        };
        let (root, encoded) = content.inventory().unwrap().encode().unwrap();
        store.cache.install_entry(root, &encoded).unwrap();
        (content.id, root)
    };
    let (dep, tested) = install("fixture.test/dep", "1.0.0", base, BTreeMap::new());
    let (_, selected) = install("fixture.test/dep", "1.1.0", high, BTreeMap::new());
    let (_, reader) = install(
        "fixture.test/reader",
        "1.0.0",
        base,
        BTreeMap::from([(
            "dep".into(),
            (
                dep.clone(),
                Binding::Floor {
                    minor: 0,
                    patch: 0,
                    tested,
                },
            ),
        )]),
    );
    fs::write(scratch.path().join("main.hirsel"), "").unwrap();
    let resolve = |minimum, picks: Selections| {
        fs::write(
            &path,
            format!(
                r#"pkg_v1.Package(name: "local/app", version: "1.0.0",
            min_hirsel: "{minimum}", charge: ChargeV1, sources: [("main.hirsel", "main")],
            dependencies: [("reader", Published(package: "fixture.test/reader", major: 1,
                root: "{reader}", locator: Store, authority: []))])"#
            ),
        )
        .unwrap();
        let mut workspace = Workspace::discover(scratch.path()).unwrap().unwrap();
        workspace.selections = picks;
        Resolution::resolve(workspace, store.clone(), true)
    };
    assert!(resolve(base, Selections::new()).is_ok());
    let picks = Selections::from([(dep, (selected, None))]);
    let refusal = resolve(base, picks.clone()).err().expect("minimum refusal");
    assert!(refusal.to_string().contains(
        "local/app@1 declares 0.5.0, but fixture.test/dep@1 1.1.0 requires Hirsel 0.5.1\n  local/app@1 -> fixture.test/reader@1 -> fixture.test/dep@1",
    ), "{refusal}");
    assert!(resolve(high, picks).is_ok());
}

#[test]
fn published_toolchain_edge_reaches_the_source_workspace_member() {
    use crate::package_content::{Binding, Content, Id, Source};
    use crate::package_lock::make_rows;
    use crate::package_sources::PackageSources;
    use crate::package_workspace::Workspace;
    use hirsel_core_ids::hirsel_version::Core;
    use std::{collections::BTreeMap, fs};

    let dir = tempfile::tempdir().unwrap();
    let programs = dir.path().join("programs");
    let jwtbind = Id {
        name: "jwtbind".into(),
        major: 1,
    };
    let mcp = Content {
        assets: Default::default(),
        comptime: Default::default(),
        id: Id {
            name: "fixture.test/mcp".into(),
            major: 1,
        },
        version: crate::package_manifest::name::Version::parse("1.0.0").unwrap(),
        min_hirsel: Core::new(0, 5, 0),
        bindings: BTreeMap::from([("jwtbind".into(), (jwtbind.clone(), Binding::Toolchain))]),
        files: BTreeMap::from([(
            "mcp.hirsel".into(),
            Source {
                module: vec!["mcp".into()],
                bytes: "pub fn proof() -> u64 { jwtbind.api.proof() }\n".into(),
            },
        )]),
        foreign: BTreeMap::new(),
    };
    let (root, encoded) = mcp.inventory().unwrap().encode().unwrap();
    let store = PackageSources::new(Some(dir.path().join("store"))).unwrap();
    store.cache.install_entry(root, &encoded).unwrap();
    let jwtbind_dir = programs.join("jwtbind");
    let app = programs.join("app");
    fs::create_dir_all(&jwtbind_dir).unwrap();
    fs::create_dir_all(&app).unwrap();
    fs::write(
        programs.join("hirsel.hcfg"),
        r#"pkg_v1.Workspace(members: ["app", "jwtbind"])"#,
    )
    .unwrap();
    fs::write(
        jwtbind_dir.join("hirsel.hcfg"),
        r#"pkg_v1.Package(name: "jwtbind", version: "1.0.0", charge: ChargeV1,
            sources: [("api.hirsel", "api")], dependencies: [])"#,
    )
    .unwrap();
    fs::write(
        jwtbind_dir.join("api.hirsel"),
        "pub fn proof() -> u64 { 271u64 }\n",
    )
    .unwrap();
    fs::write(
        app.join("hirsel.hcfg"),
        format!(
            r#"pkg_v1.Package(name: "fixture.test/app", version: "1.0.0", min_hirsel: "0.5.0",
                charge: ChargeV1, sources: [("main.hirsel", "main")], dependencies: [
                ("jwtbind", Path(package: "jwtbind", major: 1, path: "../jwtbind", authority: [])),
                ("mcp", Published(package: "fixture.test/mcp", major: 1, root: "{root}",
                    locator: Store, authority: [])),
            ])"#
        ),
    )
    .unwrap();
    fs::write(app.join("main.hirsel"), "").unwrap();

    let workspace = || Workspace::discover(&app).unwrap().unwrap();
    let untrusted = super::Resolution::resolve(
        workspace(),
        PackageSources::new(Some(dir.path().join("store"))).unwrap(),
        true,
    )
    .err()
    .expect("an ordinary workspace cannot supply jwtbind for a toolchain edge");
    assert_eq!(
        untrusted.to_string(),
        "jwtbind@1 is bound both to the toolchain, by fixture.test/mcp@1 1.0.0, and to the member jwtbind 1.0.0; only a library root (--libraries ROOT) whose programs/ holds jwtbind supplies a toolchain package from source"
    );
    let workspace = workspace().with_library_root(Some(dir.path()));
    let selected = workspace.selected().unwrap().clone();
    let resolution = super::Resolution::resolve(workspace, store, true).unwrap();
    let rows = make_rows(&resolution);
    assert_eq!(rows[&jwtbind].source_display(), "member:jwtbind");
    assert_eq!(
        rows[&mcp.id].edges,
        std::collections::BTreeSet::from([jwtbind.clone()])
    );
    assert_eq!(
        rows.into_keys().collect::<Vec<_>>(),
        [selected.clone(), mcp.id, jwtbind.clone()]
    );
    let request = resolution
        .package_dir(&selected, false, || {
            panic!("the source member supplies jwtbind")
        })
        .unwrap();
    let supplied = request
        .dependencies
        .iter()
        .find(|package| package.package == jwtbind.compiler_id())
        .unwrap();
    assert!(supplied.toolchain);

    // bug: the library root lost to the installed copy for a toolchain package only a
    // published library binds. An app outside the root binds mcp alone; the root's
    // jwtbind source, not the installed archive, answers mcp's toolchain binding.
    let outside = dir.path().join("outside");
    fs::create_dir_all(&outside).unwrap();
    fs::write(
        outside.join("hirsel.hcfg"),
        format!(
            r#"pkg_v1.Package(name: "fixture.test/outside", version: "1.0.0", min_hirsel: "0.5.0",
                charge: ChargeV1, sources: [("main.hirsel", "main")], dependencies: [
                ("mcp", Published(package: "fixture.test/mcp", major: 1, root: "{root}",
                    locator: Store, authority: [])),
            ])"#
        ),
    )
    .unwrap();
    fs::write(outside.join("main.hirsel"), "").unwrap();
    let workspace = Workspace::discover(&outside)
        .unwrap()
        .unwrap()
        .with_library_root(Some(dir.path()));
    let selected = workspace.selected().unwrap().clone();
    let store = PackageSources::new(Some(dir.path().join("store"))).unwrap();
    let resolution = super::Resolution::resolve(workspace, store, true).unwrap();
    let request = resolution
        .package_dir(&selected, false, || {
            panic!("the library root supplies jwtbind")
        })
        .unwrap();
    let supplied = request
        .dependencies
        .iter()
        .find(|package| package.package == jwtbind.compiler_id())
        .unwrap();
    assert!(supplied.toolchain);
    assert_eq!(supplied.sources[0].file, jwtbind_dir.join("api.hirsel"));
}

#[test]
fn source_toolchain_member_uses_its_own_bindings_in_lock_and_pack() {
    use crate::package_content::Binding;
    use crate::package_lock::{Lock, make_rows};
    use crate::package_resolve::Resolution;
    use crate::package_sources::PackageSources;
    use crate::package_workspace::Workspace;
    use hirsel_pkg::package_lock::Mode;
    use std::fs;

    let dir = tempfile::tempdir().unwrap();
    let programs = dir.path().join("programs");
    let jwtbind = programs.join("jwtbind");
    let app = programs.join("app");
    fs::create_dir_all(&jwtbind).unwrap();
    fs::create_dir_all(&app).unwrap();
    fs::write(
        programs.join("hirsel.hcfg"),
        r#"pkg_v1.Workspace(members: ["app", "jwtbind"])"#,
    )
    .unwrap();
    fs::write(
        jwtbind.join("hirsel.hcfg"),
        r#"pkg_v1.Package(name: "jwtbind", version: "1.0.0", charge: ChargeV1,
            sources: [("api.hirsel", "api")], dependencies: [])"#,
    )
    .unwrap();
    fs::write(
        jwtbind.join("api.hirsel"),
        "pub fn proof() -> u64 { 271u64 }\n",
    )
    .unwrap();
    fs::write(
        app.join("hirsel.hcfg"),
        r#"pkg_v1.Package(name: "fixture.test/app", version: "1.0.0", min_hirsel: "0.6.0",
            charge: ChargeV1, sources: [("main.hirsel", "main")], dependencies: [
                ("jwtbind", Toolchain(package: "jwtbind", major: 1, authority: [])),
            ])"#,
    )
    .unwrap();
    fs::write(app.join("main.hirsel"), "").unwrap();

    let libraries = dir.path().join("libraries");
    fs::create_dir_all(libraries.join("programs")).unwrap();
    std::os::unix::fs::symlink(&jwtbind, libraries.join("programs/jwtbind")).unwrap();
    let workspace = Workspace::discover_pack(&app)
        .unwrap()
        .unwrap()
        .with_library_root(Some(&libraries));
    let selected = workspace.selected().unwrap().clone();
    let jwtbind = workspace.members[&selected].aliases["jwtbind"].clone();
    let store = PackageSources::new(Some(dir.path().join("store"))).unwrap();
    let mut resolution = Resolution::resolve_pack(workspace, store, false, &selected).unwrap();
    let rows = make_rows(&resolution);
    assert_eq!(rows[&jwtbind].source_display(), "member:jwtbind");
    assert_eq!(
        rows[&jwtbind].version().map(ToString::to_string).as_deref(),
        Some("1.0.0")
    );
    assert_eq!(
        rows[&selected].edges,
        std::collections::BTreeSet::from([jwtbind.clone()])
    );
    assert_eq!(
        rows.into_keys().collect::<Vec<_>>(),
        [selected.clone(), jwtbind.clone()]
    );
    Lock::compare(&resolution, Mode::UPDATE)
        .unwrap()
        .commit(&resolution.workspace)
        .unwrap();
    Lock::compare(&resolution, Mode::FROZEN).unwrap();

    let (_, archive) = resolution.make_archive(&selected).unwrap();
    assert_eq!(
        archive.entries[&archive.head].content.bindings["jwtbind"],
        (jwtbind, Binding::Toolchain)
    );
}

#[test]
fn package_member_root_enforces_content_file_limit() {
    use crate::package_content::{Root, Source};
    use crate::package_resolve::Resolution;
    use crate::package_sources::PackageSources;
    use crate::package_workspace::Workspace;

    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join(crate::package_dir::MANIFEST), r#"pkg_v1.Package(name: "fixture.test/demo", version: "1.0.0", min_hirsel: "0.6.0", charge: ChargeV1, sources: [("demo.hirsel", "demo")], dependencies: [])"#).unwrap();
    std::fs::write(dir.path().join("demo.hirsel"), "").unwrap();
    let mut workspace = Workspace::discover(dir.path()).unwrap().unwrap();
    let id = workspace.member.clone().unwrap();
    let content = &mut workspace.members.get_mut(&id).unwrap().content;
    content.files.clear();
    let source = Source {
        module: vec!["m".into()],
        bytes: bytes::Bytes::new(),
    };
    // C v7, minimum 0.6.0, fixture.test/demo 1.0.0, charge-v1, no bindings, and a 65,537-file count.
    let mut wire =
        b"\x07\x00\x06\x00\x11fixture.test/demo\x01\x00\x00\x00\x09charge-v1\x80\x80\x80\x08\x80\x80\x80 \x80 \x80\x80\x80\x10\x00\x81\x80\x04"
            .to_vec();
    for index in 0..65_537 {
        let path = format!("{index:05}.hirsel");
        wire.push(12);
        wire.extend_from_slice(path.as_bytes());
        wire.extend_from_slice(b"\x01\x01m\x00");
        content.files.insert(path, source.clone());
    }
    wire.extend([0, 0]); // No foreign modules or assets.
    assert_eq!(wire.len(), 1_114_185);
    let store = PackageSources::new(Some(dir.path().join("packages"))).unwrap();
    let mut resolution = Resolution::resolve(workspace, store, false).unwrap();
    assert_eq!(
        resolution.member_root(&id).unwrap_err(),
        "over the limit of 65536 files and archive rows"
    );

    let content = &mut resolution.workspace.members.get_mut(&id).unwrap().content;
    content.files.pop_last().unwrap();
    wire[51] = 0x80; // First byte of the canonical 65,536 count.
    wire.truncate(wire.len() - 19);
    wire.extend([0, 0]);
    assert_eq!(resolution.member_root(&id).unwrap(), Root::of(&wire));
}

#[test]
fn workspace_selection_refusal_names_declared_members() {
    use crate::package_workspace::{Workspace, WorkspaceRootRefusal};

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let manifest = root.join("hirsel.hcfg");
    let app_manifest = |name: &str| {
        format!(
            "Package(name: \"fixture.test/{name}\", version: \"1.0.0\", min_hirsel: \"0.4.4\", charge: ChargeV1, sources: [(\"main.hirsel\", \"main\")], dependencies: [])"
        )
    };
    for members in [
        vec!["tools/replay".to_owned(), "apps/web".to_owned()],
        (0..16).rev().map(|i| format!("apps/p{i:02}")).collect(),
    ] {
        for (i, member) in members.iter().enumerate() {
            let path = root.join(member);
            std::fs::create_dir_all(&path).unwrap();
            std::fs::write(
                path.join("hirsel.hcfg"),
                format!("pkg_v1.{}", app_manifest(&format!("m{i}"))),
            )
            .unwrap();
            std::fs::write(path.join("main.hirsel"), "pub fn answer() -> u64 { 1 }").unwrap();
        }
        std::fs::write(&manifest, format!("pkg_v1.Workspace(members: {members:?})")).unwrap();
        let mut expected = members.clone();
        expected.sort();
        let shown = expected.len().min(12);
        for discover in [Workspace::discover, Workspace::discover_pack] {
            let error = discover(root)
                .err()
                .expect("workspace root requires selection");
            let refusal = error.downcast_ref::<WorkspaceRootRefusal>().unwrap();
            let human = refusal.to_string();
            assert!(human.contains("name a member directory"), "{human}");
            for (i, member) in expected.iter().enumerate() {
                assert_eq!(human.contains(&format!("{member:?}")), i < shown, "{human}");
            }
            let machine = serde_json::to_value(refusal).unwrap();
            assert_eq!(machine["members"], serde_json::json!(&expected[..shown]));
            assert_eq!(machine["omitted"], members.len() - shown);
            for (i, member) in members.iter().enumerate() {
                let selected = discover(&root.join(member)).unwrap().unwrap();
                assert_eq!(
                    selected.selected().unwrap().name,
                    format!("fixture.test/m{i}")
                );
            }
        }
        std::fs::write(root.join("main.hirsel"), "pub fn answer() -> u64 { 1 }").unwrap();
        std::fs::write(
            &manifest,
            format!(
                "pkg_v1.Workspace(members: {members:?}, root_package: Some({}))",
                app_manifest("root")
            ),
        )
        .unwrap();
        let selected = Workspace::discover(root).unwrap().unwrap();
        assert_eq!(selected.selected().unwrap().name, "fixture.test/root");
    }
}

#[test]
fn compiler_pin_preserves_package_content_and_lock() {
    use crate::package_content::Root;
    use crate::package_lock::Lock;
    use crate::package_resolve::Resolution;
    use crate::package_sources::PackageSources;
    use crate::package_workspace::Workspace;
    use hirsel_pkg::package_lock::Mode;

    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("demo.hirsel"), "").unwrap();
    let expected_root = Root::of(
        b"\x07\x00\x06\x00\x11fixture.test/demo\x01\x00\x00\x00\x09charge-v1\x80\x80\x80\x08\x80\x80\x80 \x80 \x80\x80\x80\x10\x00\x01\x0bdemo.hirsel\x01\x04demo\x00\x00\x00",
    );
    let expected_lock = concat!(
        "// hirsel.lock: written by hirsel; do not edit.\n",
        "pkg_v1.Lock(\n",
        "    packages: [\n",
        "        (\"fixture.test/demo@1\", LockRow(\n",
        "            kind: Member(\n",
        "                version: \"1.0.0\",\n",
        "                dir: \".\",\n",
        "            ),\n",
        "            edges: [],\n",
        "        )),\n",
        "    ],\n",
        ")\n",
    );
    for pin in [
        "",
        r#"toolchain: Some(ToolchainPin(request: "pre", release: "1.0.0-pre", record_sha256: "abababababababababababababababababababababababababababababababab")),"#,
    ] {
        std::fs::write(dir.path().join("hirsel.hcfg"), format!(
            r#"pkg_v1.Package({pin} name: "fixture.test/demo", version: "1.0.0", min_hirsel: "0.6.0", charge: ChargeV1, sources: [("demo.hirsel", "demo")], dependencies: [])"#,
        )).unwrap();
        let workspace = Workspace::discover(dir.path()).unwrap().unwrap();
        let id = workspace.member.clone().unwrap();
        let store = PackageSources::new(Some(dir.path().join("packages"))).unwrap();
        let mut res = Resolution::resolve(workspace, store, false).unwrap();
        assert_eq!(res.member_root(&id).unwrap(), expected_root);
        Lock::compare(&res, Mode::UPDATE)
            .unwrap()
            .commit(&res.workspace)
            .unwrap();
        assert_eq!(
            std::fs::read_to_string(dir.path().join("hirsel.lock")).unwrap(),
            expected_lock
        );
    }
}

/// L56 (packages.md MIN-1, MIN-3, MIN-4; diagnostics from packages.md section 9).
/// Catches a loader that applies the schema before the minimum, so a package
/// written for a later Hirsel reports `unknown field` instead of naming the
/// upgrade, and one that refuses a minimum a local build or a later core meets.
/// The package description rule (`pkg_v1.check_package`), read through the
/// manifest reader. Oracle: packages.md's "a nonempty single line" with
/// Unicode's tables: White_Space alone is blank, and a Cc character (U+0000 to
/// U+001F, U+007F to U+009F) breaks the line. Bugs: a trim that knows only
/// ASCII spaces, a control check that stops at C0 or misses DEL, a rule that
/// refuses interior spacing or non-ASCII text, or a reader that skips the
/// rule on a workspace's root package.
#[test]
fn package_description_is_a_nonempty_single_line() {
    use crate::package_manifest::Manifest;

    let path = std::path::Path::new("app/hirsel.hcfg");
    let package = |description: &str| {
        format!(
            "pkg_v1.Package(name: \"fixture.test/demo\", version: \"2.1.0\", min_hirsel: \"0.4.4\", \
             charge: ChargeV1, sources: [(\"demo.hirsel\", \"demo\")], dependencies: [], \
             description: {description})"
        )
    };
    let refused = "description is not a nonempty single line";
    for (description, expected) in [
        ("None", None),
        (r#"Some("Fast caf\u{e9} parser, v2")"#, None),
        (r#"Some("a\u{a0}b\u{3000}c")"#, None),
        (r#"Some("")"#, Some(refused)),
        (r#"Some("   ")"#, Some(refused)),
        (r#"Some("\u{3000}\u{a0}")"#, Some(refused)),
        (r#"Some("first\nsecond")"#, Some(refused)),
        (r#"Some("tab\there")"#, Some(refused)),
        (r#"Some("del\u{7f}")"#, Some(refused)),
        (r#"Some("next\u{85}line")"#, Some(refused)),
        (r#"Some("end\u{9f}")"#, Some(refused)),
    ] {
        let member = package(description);
        let workspace = format!(
            "pkg_v1.Workspace(members: [], root_package: Some({}))",
            member.trim_start_matches("pkg_v1.")
        );
        for manifest in [member, workspace] {
            let result = Manifest::parse(manifest.as_bytes(), path);
            match expected {
                None => {
                    if let Err(error) = result {
                        panic!("{manifest}\n{error}");
                    }
                }
                Some(expected) => {
                    let error = result
                        .err()
                        .unwrap_or_else(|| panic!("{manifest} was accepted"));
                    assert!(error.contains(expected), "{manifest}\n{error}");
                }
            }
        }
    }
}

/// L57 (MIN-3): items 1 and 2 decide before anything else is read. Hand-built `C` with
/// encoding version 8 and bytes after the minimum that no version reads; old version 6 is
/// refused as `unknown version 6`.
#[test]
fn package_l57_minimum_decides_before_the_encoding_version() {
    use crate::package_content::Content;
    use hirsel_core_ids::hirsel_version::HirselVersion;

    let release = HirselVersion::from_release(Some("0.4.4")).unwrap();
    let future =
        |minimum: &[u8]| bytes::Bytes::from([&[8][..], minimum, b"\xff\xff\xff garbage"].concat());
    // 999.0.0 is unsatisfied by 0.4.4: the minimum refusal, not the unknown version.
    assert_eq!(
        Content::decode_for(&future(b"\xe7\x07\x00\x00"), false, &release)
            .err()
            .unwrap(),
        "requires Hirsel 999.0.0 or later; this is Hirsel 0.4.4"
    );
    assert_eq!(
        Content::decode_for(&future(b"\x00\x04\x04"), false, &release)
            .err()
            .unwrap(),
        "unknown version 8"
    );
    // Version 6 is retired (/wholehog): refused as unknown version 6.
    let version_6 = bytes::Bytes::from_static(
        b"\x06\x00\x05\x00\x11fixture.test/demo\x01\x00\x00\x00\x09charge-v1\x80\x80\x80\x08\x80\x80\x80 \x80 \x80\x80\x80\x10\x00\x01\x0bdemo.hirsel\x01\x04demo\x00\x00",
    );
    assert_eq!(
        Content::decode_for(&version_6, false, &release)
            .err()
            .unwrap(),
        "unknown version 6"
    );
    // A version below 7 is refused before reading its second byte as a minimum.
    let version_3 = bytes::Bytes::from_static(b"\x03\xe7\x07\x00\x00");
    assert_eq!(
        Content::decode_for(&version_3, false, &release)
            .err()
            .unwrap(),
        "unknown version 3"
    );
}

#[test]
fn package_store_v6_entry_reports_unknown_encoding_not_damaged() {
    use crate::package_content::Root;
    use crate::package_resolve::Resolution;
    use crate::package_sources::PackageSources;
    use crate::package_workspace::Workspace;

    let dir = tempfile::tempdir().unwrap();
    let store_dir = dir.path().join("store");
    let app_dir = dir.path().join("app");
    std::fs::create_dir_all(&app_dir).unwrap();
    std::fs::write(
        app_dir.join("main.hirsel"),
        "pub fn main() -> u64 { 0u64 }\n",
    )
    .unwrap();

    // Intact v6 content bytes whose SHA-256 matches its store root.
    let version_6 = b"\x06\x00\x05\x00\x11fixture.test/demo\x01\x00\x00\x00\x09charge-v1\x80\x80\x80\x08\x80\x80\x80 \x80 \x80\x80\x80\x10\x00\x01\x0bdemo.hirsel\x01\x04demo\x00\x00";
    let v6_root = Root::of(version_6);
    let store = PackageSources::new(Some(store_dir.clone())).unwrap();
    store.cache.install_entry(v6_root, version_6).unwrap();

    let direct_err = store
        .cache
        .read(v6_root)
        .err()
        .expect("v6 entry must be refused as unsupported encoding");
    assert!(
        direct_err.to_string().contains("unknown encoding 6"),
        "expected unknown encoding 6, got: {direct_err}"
    );

    std::fs::write(
        app_dir.join(crate::package_dir::MANIFEST),
        format!(
            r#"pkg_v1.Package(
    name: "local/app",
    version: "1.0.0",
    min_hirsel: "0.6.0",
    charge: ChargeV1,
    sources: [("main.hirsel", "main")],
    dependencies: [("demo", Published(package: "fixture.test/demo", major: 1, root: "{v6_root}", locator: Store, authority: []))],
)
"#
        ),
    )
    .unwrap();

    let workspace = Workspace::discover(&app_dir).unwrap().unwrap();
    let error = Resolution::resolve(workspace, store.clone(), true)
        .err()
        .expect("resolving v6 root must fail")
        .to_string();
    assert!(
        error.contains("unknown encoding 6"),
        "expected unknown encoding 6, got: {error}"
    );
    assert!(
        !error.contains("damaged in the package store"),
        "must not misreport v6 entry as store damage: {error}"
    );

    // A genuinely corrupted store entry (hash mismatch) still reports store damage.
    let mut flipped = version_6.to_vec();
    flipped[0] ^= 0xff;
    store.cache.install_entry(v6_root, &flipped).unwrap();
    let workspace = Workspace::discover(&app_dir).unwrap().unwrap();
    let damaged = Resolution::resolve(workspace, store, true)
        .err()
        .expect("corrupted entry must fail")
        .to_string();
    assert!(
        damaged.contains("damaged in the package store"),
        "corrupted entry should still report store damage, got: {damaged}"
    );
}

/// FFI-2 / packages §1: two packages that differ only in an archive row's `system` list
/// have distinct canonical `C` roots, matching hand-encoded C v7 bytes.
#[test]
fn system_library_list_enters_the_package_root() {
    use crate::package_content::{Content, Root};
    use crate::package_resolve::Resolution;
    use crate::package_sources::PackageSources;
    use crate::package_workspace::Workspace;
    use hirsel_core_ids::hirsel_version::HirselVersion;

    let release = HirselVersion::from_release(Some("0.6.0")).unwrap();
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("native.hirsel"), "").unwrap();
    std::fs::write(dir.path().join("libdemo.a"), b"abc").unwrap();
    let pin_hex = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
    let pin = hirsel_core_ids::hex::decode(pin_hex).unwrap();
    let write_manifest = |target: &str, system_field: &str| {
        std::fs::write(
            dir.path().join(crate::package_dir::MANIFEST),
            format!(
                r#"pkg_v1.Package(
    name: "fixture.test/demo",
    version: "1.0.0",
    min_hirsel: "0.6.0",
    charge: ChargeV1,
    sources: [("native.hirsel", "native")],
    dependencies: [],
    foreign: Some([("native", Native(
        symbols: "hd_",
        thread: Some(Own),
        archives: [ArchiveFile(
            target: "{target}",
            file: "libdemo.a",
            sha256: "{pin_hex}",
            {system_field}
        )],
    ))]),
)"#
            ),
        )
        .unwrap();
    };
    let build_root = |system_field: &str| {
        write_manifest("x86_64-unknown-linux-gnu", system_field);
        let workspace = Workspace::discover(dir.path()).unwrap().unwrap();
        let id = workspace.member.clone().unwrap();
        let store = PackageSources::new(Some(dir.path().join("packages"))).unwrap();
        let mut res = Resolution::resolve(workspace, store, false).unwrap();
        res.member_root(&id).unwrap()
    };
    let hand_c = |system: &[&str]| {
        let mut out = b"\x07\x00\x06\x00\x11fixture.test/demo\x01\x00\x00\x00\x09charge-v1\x80\x80\x80\x08\x80\x80\x80 \x80 \x80\x80\x80\x10\x00\x01\x0dnative.hirsel\x01\x06native\x00".to_vec();
        // 1 foreign module `native`, prefix `hd_`, containment 0 (native), thread 1 (Own), 1 row.
        out.extend_from_slice(b"\x01\x01\x06native\x03hd_\x00\x01\x01");
        out.extend_from_slice(b"\x18x86_64-unknown-linux-gnu\x09libdemo.a");
        out.extend_from_slice(&pin);
        out.push(system.len() as u8);
        for lib in system {
            out.push(lib.len() as u8);
            out.extend_from_slice(lib.as_bytes());
        }
        out.extend_from_slice(b"\x03abc\x00");
        out
    };
    let without = build_root("");
    let with_sys = build_root(r#"system: Some(["xkbcommon", "vulkan"]),"#);
    let expected_without = hand_c(&[]);
    let expected_with = hand_c(&["vulkan", "xkbcommon"]);
    assert_eq!(without, Root::of(&expected_without));
    assert_eq!(with_sys, Root::of(&expected_with));
    assert_ne!(without, with_sys);
    let decoded = Content::decode_for(&bytes::Bytes::from(expected_with), false, &release).unwrap();
    let module = &decoded.foreign[&vec!["native".to_owned()]];
    assert_eq!(module.thread(), hirsel_core_ids::ForeignThread::Own);
    assert_eq!(
        module.archives().unwrap()["x86_64-unknown-linux-gnu"].system,
        ["vulkan", "xkbcommon"]
    );
    // Out-of-order system libraries are refused by the decoder.
    let unordered = hand_c(&["xkbcommon", "vulkan"]);
    assert_eq!(
        Content::decode_for(&bytes::Bytes::from(unordered), false, &release)
            .err()
            .unwrap(),
        "system libraries out of order at vulkan"
    );
    write_manifest("aarch64-apple-darwin", r#"system: Some(["Cocoa"]),"#);
    assert_eq!(
        Workspace::discover(dir.path()).err().unwrap().to_string(),
        format!(
            "{}: foreign.native: Cocoa is not a system library of aarch64-apple-darwin",
            dir.path().join(crate::package_dir::MANIFEST).display(),
        ),
    );
}

/// L60 (MIN-6), the encoding half: a member whose minimum is below the first Hirsel that
/// reads the encoding is refused by `make_archive` before giving the caller archive bytes.
#[test]
fn package_l60_pack_refuses_a_minimum_below_the_encodings_first_reader() {
    use crate::package_resolve::Resolution;
    use crate::package_sources::PackageSources;
    use crate::package_workspace::Workspace;

    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("demo.hirsel"), "").unwrap();
    std::fs::write(dir.path().join(crate::package_dir::MANIFEST), r#"pkg_v1.Package(name: "fixture.test/demo", version: "1.0.0", min_hirsel: "0.4.4", charge: ChargeV1, sources: [("demo.hirsel", "demo")], dependencies: [])"#).unwrap();
    let workspace = Workspace::discover(dir.path()).unwrap().unwrap();
    let id = workspace.member.clone().unwrap();
    let manifest = workspace.members[&id].manifest_path.display().to_string();
    let store = PackageSources::new(Some(dir.path().join("packages"))).unwrap();
    let mut res = Resolution::resolve(workspace, store, false).unwrap();
    assert_eq!(
        res.make_archive(&id).err().unwrap(),
        format!(
            "{manifest}: min_hirsel: this Hirsel writes package encoding 7, which Hirsel 0.6.0 first reads; declare at least \"0.6.0\""
        )
    );
}
