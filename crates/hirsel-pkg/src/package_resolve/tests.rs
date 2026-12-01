#[test]
fn package_member_root_enforces_content_file_limit() {
    use crate::package_content::{Root, Source};
    use crate::package_resolve::Resolution;
    use crate::package_store::PackageStore;
    use crate::package_workspace::Workspace;

    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join(crate::package_dir::MANIFEST), r#"pkg_v1.Package(name: "fixture.test/demo", version: "1.0.0", min_hirsel: "0.4.4", charge: ChargeV1, sources: [("demo.hirsel", "demo")], dependencies: [])"#).unwrap();
    std::fs::write(dir.path().join("demo.hirsel"), "").unwrap();
    let mut workspace = Workspace::discover(dir.path()).unwrap().unwrap();
    let id = workspace.member.clone().unwrap();
    let content = &mut workspace.members.get_mut(&id).unwrap().content;
    content.files.clear();
    let source = Source {
        module: vec!["m".into()],
        bytes: bytes::Bytes::new(),
    };
    // C v4, minimum 0.4.4, fixture.test/demo 1.0.0, charge-v1, no bindings, and a 65,537-file count.
    let mut wire =
        b"\x04\x00\x04\x04\x11fixture.test/demo\x01\x00\x00\x00\x09charge-v1\x00\x81\x80\x04"
            .to_vec();
    for index in 0..65_537 {
        let path = format!("{index:05}.hirsel");
        wire.push(12);
        wire.extend_from_slice(path.as_bytes());
        wire.extend_from_slice(b"\x01\x01m\x00");
        content.files.insert(path, source.clone());
    }
    wire.push(0); // No foreign modules.
    assert_eq!(wire.len(), 1_114_170);
    let store = PackageStore::new(Some(dir.path().join("packages"))).unwrap();
    let mut resolution = Resolution::resolve(workspace, store, false).unwrap();
    assert_eq!(
        resolution.member_root(&id).unwrap_err(),
        "over the limit of 65536 files and archive rows"
    );

    let content = &mut resolution.workspace.members.get_mut(&id).unwrap().content;
    content.files.pop_last().unwrap();
    wire[37] = 0x80; // First byte of the canonical 65,536 count.
    wire.truncate(wire.len() - 18);
    wire.push(0);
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
    use crate::package_lock::{Lock, Mode};
    use crate::package_resolve::Resolution;
    use crate::package_store::PackageStore;
    use crate::package_workspace::Workspace;

    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("demo.hirsel"), "").unwrap();
    let expected_root = Root::of(
        b"\x04\x00\x04\x04\x11fixture.test/demo\x01\x00\x00\x00\x09charge-v1\x00\x01\x0bdemo.hirsel\x01\x04demo\x00\x00",
    );
    let expected_lock = "# hirsel.lock: written by hirsel; do not edit.\nversion = 2\n\n[[package]]\nid = \"fixture.test/demo@1\"\nversion = \"1.0.0\"\nsource = \"member:.\"\nedges = []\n";
    for pin in [
        "",
        r#"toolchain: Some(ToolchainPin(request: "pre", release: "1.0.0-pre", record_sha256: "abababababababababababababababababababababababababababababababab")),"#,
    ] {
        std::fs::write(dir.path().join("hirsel.hcfg"), format!(
            r#"pkg_v1.Package({pin} name: "fixture.test/demo", version: "1.0.0", min_hirsel: "0.4.4", charge: ChargeV1, sources: [("demo.hirsel", "demo")], dependencies: [])"#,
        )).unwrap();
        let workspace = Workspace::discover(dir.path()).unwrap().unwrap();
        let id = workspace.member.clone().unwrap();
        let store = PackageStore::new(Some(dir.path().join("packages"))).unwrap();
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

#[test]
fn minimum_hirsel_is_read_before_the_schema() {
    use crate::package_manifest::Manifest;
    use hirsel_core_ids::hirsel_version::HirselVersion;

    let path = std::path::Path::new("app/hirsel.hcfg");
    let package = |head: &str, minimum: &str, extra: &str| {
        format!(
            "{head}Package(name: \"fixture.test/demo\", version: \"2.1.0\",{minimum} charge: ChargeV1, \
             sources: [(\"demo.hirsel\", \"demo\")], dependencies: []{extra})"
        )
    };
    let future = ", later_field: Some(Later(depth: 3))";
    let unsatisfied = "app/hirsel.hcfg: min_hirsel: fixture.test/demo@2 requires Hirsel 9.0.0 or later; \
                       this is Hirsel 0.5.0-pre\n  to upgrade, run: hirsel upgrade";
    let released = HirselVersion::from_release(Some("v0.5.0-pre")).unwrap();
    let local = HirselVersion::from_release(None).unwrap();
    let nested = format!(
        "pkg_v7.Workspace(members: [], root_package: Some({}), later: Later)",
        package("", " min_hirsel: \"9.0.0\",", future)
    );
    for (manifest, running, expected) in [
        (package("pkg_v1.", " min_hirsel: \"9.0.0\",", future), &released, unsatisfied),
        (package("pkg_v2.", " min_hirsel: \"9.0.0\",", future), &released, unsatisfied),
        (nested, &released, unsatisfied),
        // Satisfied, by the core or by a local build: the schema decides.
        (package("pkg_v1.", " min_hirsel: \"0.5.0\",", future), &released, "unknown field"),
        (package("pkg_v1.", " min_hirsel: \"9.0.0\",", future), &local, "unknown field"),
        // MIN-1 on a manifest this schema reads.
        (
            package("pkg_v1.", "", ""),
            &released,
            "app/hirsel.hcfg: min_hirsel: a package declares its minimum Hirsel, for example min_hirsel: \"",
        ),
        (
            package("pkg_v1.", " min_hirsel: \"0.4\",", ""),
            &released,
            "app/hirsel.hcfg: min_hirsel: \"0.4\" is not MAJOR.MINOR.PATCH",
        ),
        (
            package("pkg_v1.", " min_hirsel: \"0.4.3\",", ""),
            &released,
            "app/hirsel.hcfg: min_hirsel: \"0.4.3\" is below 0.4.4, the first Hirsel that reads min_hirsel",
        ),
        (
            "pkg_v1.Package(name: \"store\", version: \"1.0.0\", min_hirsel: \"0.4.4\", charge: ChargeV1, \
             sources: [(\"store.hirsel\", \"store\")], dependencies: [])"
                .into(),
            &released,
            "app/hirsel.hcfg: min_hirsel: a toolchain package declares no minimum",
        ),
    ] {
        let error = Manifest::classify_as(manifest.as_bytes(), path, running)
            .1
            .err()
            .unwrap_or_else(|| panic!("{manifest} was accepted"));
        assert!(
            error.starts_with(expected) || (expected == "unknown field" && error.contains(expected) && !error.contains("min_hirsel")),
            "{manifest}\n{error}"
        );
    }
}

/// L57 (MIN-3): items 1 and 2 decide before anything else is read. Hand-built `C` with
/// encoding version 5 and bytes after the minimum that no version reads.
#[test]
fn package_l57_minimum_decides_before_the_encoding_version() {
    use crate::package_content::Content;
    use hirsel_core_ids::hirsel_version::HirselVersion;

    let release = HirselVersion::from_release(Some("0.4.4")).unwrap();
    let future =
        |minimum: &[u8]| bytes::Bytes::from([&[5][..], minimum, b"\xff\xff\xff garbage"].concat());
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
        "unknown version 5"
    );
    // A version below 4 has no minimum: its second byte is never read as one.
    let version_3 = bytes::Bytes::from_static(b"\x03\xe7\x07\x00\x00");
    assert_eq!(
        Content::decode_for(&version_3, false, &release)
            .err()
            .unwrap(),
        "unknown version 3"
    );
}

/// L60 (MIN-6), the encoding half: a member whose minimum is below the first Hirsel that
/// reads the encoding is refused before the archive leaves `make_archive`. The first
/// reader is the minimum base today, which no manifest can go below, so the law raises it.
#[test]
fn package_l60_pack_refuses_a_minimum_below_the_encodings_first_reader() {
    use crate::package_resolve::Resolution;
    use crate::package_store::PackageStore;
    use crate::package_workspace::Workspace;
    use hirsel_core_ids::hirsel_version::Core;

    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("demo.hirsel"), "").unwrap();
    std::fs::write(dir.path().join(crate::package_dir::MANIFEST), r#"pkg_v1.Package(name: "fixture.test/demo", version: "1.0.0", min_hirsel: "0.4.4", charge: ChargeV1, sources: [("demo.hirsel", "demo")], dependencies: [])"#).unwrap();
    let workspace = Workspace::discover(dir.path()).unwrap().unwrap();
    let id = workspace.member.clone().unwrap();
    let manifest = workspace.members[&id].manifest_path.display().to_string();
    let store = PackageStore::new(Some(dir.path().join("packages"))).unwrap();
    let mut res = Resolution::resolve(workspace, store, false).unwrap();
    let (_, archive) = res.make_archive(&id).unwrap();
    assert_eq!(res.pack_minimums(&archive, Core::new(0, 4, 4)), Ok(()));
    assert_eq!(
        res.pack_minimums(&archive, Core::new(0, 5, 0)).unwrap_err(),
        format!(
            "{manifest}: min_hirsel: this Hirsel writes package encoding 4, which Hirsel 0.5.0 first reads; declare at least \"0.5.0\""
        )
    );
}
