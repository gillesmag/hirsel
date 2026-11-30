#[test]
fn package_member_root_enforces_content_file_limit() {
    use crate::package_content::{Root, Source};
    use crate::package_resolve::Resolution;
    use crate::package_store::PackageStore;
    use crate::package_workspace::Workspace;

    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join(crate::package_dir::MANIFEST), r#"pkg_v1.Package(name: "fixture.test/demo", version: "1.0.0", charge: ChargeV1, sources: [("demo.hirsel", "demo")], dependencies: [])"#).unwrap();
    std::fs::write(dir.path().join("demo.hirsel"), "").unwrap();
    let mut workspace = Workspace::discover(dir.path()).unwrap().unwrap();
    let id = workspace.member.clone().unwrap();
    let content = &mut workspace.members.get_mut(&id).unwrap().content;
    content.files.clear();
    let source = Source {
        module: vec!["m".into()],
        bytes: bytes::Bytes::new(),
    };
    // C v3, fixture.test/demo 1.0.0, charge-v1, no bindings, and a 65,537-file count.
    let mut wire =
        b"\x03\x11fixture.test/demo\x01\x00\x00\x00\x09charge-v1\x00\x81\x80\x04".to_vec();
    for index in 0..65_537 {
        let path = format!("{index:05}.hirsel");
        wire.push(12);
        wire.extend_from_slice(path.as_bytes());
        wire.extend_from_slice(b"\x01\x01m\x00");
        content.files.insert(path, source.clone());
    }
    wire.push(0); // No foreign modules.
    assert_eq!(wire.len(), 1_114_167);
    let store = PackageStore::new(Some(dir.path().join("packages"))).unwrap();
    let mut resolution = Resolution::resolve(workspace, store, false).unwrap();
    assert_eq!(
        resolution.member_root(&id).unwrap_err(),
        "over the limit of 65536 files and archive rows"
    );

    let content = &mut resolution.workspace.members.get_mut(&id).unwrap().content;
    content.files.pop_last().unwrap();
    wire[34] = 0x80; // First byte of the canonical 65,536 count.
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
            "Package(name: \"fixture.test/{name}\", version: \"1.0.0\", charge: ChargeV1, sources: [(\"main.hirsel\", \"main\")], dependencies: [])"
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
        b"\x03\x11fixture.test/demo\x01\x00\x00\x00\x09charge-v1\x00\x01\x0bdemo.hirsel\x01\x04demo\x00\x00",
    );
    let expected_lock = "# hirsel.lock: written by hirsel; do not edit.\nversion = 2\n\n[[package]]\nid = \"fixture.test/demo@1\"\nversion = \"1.0.0\"\nsource = \"member:.\"\nedges = []\n";
    for pin in [
        "",
        r#"toolchain: Some(ToolchainPin(request: "pre", release: "1.0.0-pre", record_sha256: "abababababababababababababababababababababababababababababababab")),"#,
    ] {
        std::fs::write(dir.path().join("hirsel.hcfg"), format!(
            r#"pkg_v1.Package({pin} name: "fixture.test/demo", version: "1.0.0", charge: ChargeV1, sources: [("demo.hirsel", "demo")], dependencies: [])"#,
        )).unwrap();
        let workspace = Workspace::discover(dir.path()).unwrap().unwrap();
        let id = workspace.member.clone().unwrap();
        let store = PackageStore::new(Some(dir.path().join("packages"))).unwrap();
        let mut res = Resolution::resolve(workspace, store, false).unwrap();
        assert_eq!(res.member_root(&id).unwrap(), expected_root);
        Lock::compare(&res, Mode::Update)
            .unwrap()
            .commit(&res.workspace)
            .unwrap();
        assert_eq!(
            std::fs::read_to_string(dir.path().join("hirsel.lock")).unwrap(),
            expected_lock
        );
    }
}
