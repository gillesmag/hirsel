use super::super::Resolution;
use crate::package_lock::{Lock, make_rows};
use crate::package_sources::PackageSources;
use crate::package_workspace::Workspace;
use std::fs;

#[test]
fn test_dependency_lock_does_not_enter_canonical_content() {
    let temp = tempfile::tempdir().unwrap();
    let work = temp.path();
    let app = work.join("app");
    let support = work.join("support");
    fs::create_dir(&app).unwrap();
    fs::create_dir(&support).unwrap();
    fs::write(
        work.join("hirsel.hcfg"),
        r#"pkg_v1.Workspace(members: ["app", "support"])"#,
    )
    .unwrap();
    let package = |name, extra| {
        format!(
            r#"pkg_v1.Package(name: "fixture.test/{name}", version: "1.0.0", min_hirsel: "0.4.4",
                charge: ChargeV1, sources: [("lib.hirsel", "{name}")], dependencies: [], {extra})"#
        )
    };
    fs::write(support.join("hirsel.hcfg"), package("support", "")).unwrap();
    fs::write(
        support.join("lib.hirsel"),
        "pub fn answer() -> u8 { 42u8 }\n",
    )
    .unwrap();
    fs::write(app.join("lib.hirsel"), "pub fn answer() -> u8 { 7u8 }\n").unwrap();
    let manifest = app.join("hirsel.hcfg");
    fs::write(&manifest, package("app", "")).unwrap();
    let store = || PackageSources::new(Some(work.join("packages"))).unwrap();
    let discover = || Workspace::discover(&app).unwrap().unwrap();
    let baseline = discover();
    let id = baseline.selected().unwrap().clone();
    let mut baseline = Resolution::resolve(baseline, store(), true).unwrap();
    let base_c = baseline.member_root(&id).unwrap();
    fs::write(
        &manifest,
        package(
            "app",
            r#"tests: Some(Tests(sources: [], root_limit: None, grants: [], runs: [],
            dependencies: Some([("probe", Path(package: "fixture.test/support", major: 1,
                path: "../support", authority: []))])))"#,
        ),
    )
    .unwrap();
    let normal = Resolution::resolve(discover(), store(), true).unwrap();
    let mut tests = Resolution::resolve_tests(discover(), store(), true).unwrap();
    assert_eq!(tests.member_root(&id).unwrap(), base_c);
    assert!(make_rows(&normal)[&id].edges.is_empty());
    let edges = &make_rows(&tests)[&id].edges;
    assert_eq!(
        edges.iter().map(ToString::to_string).collect::<Vec<_>>(),
        ["fixture.test/support@1"]
    );
    assert_eq!(
        Lock::workspace_name(&normal.workspace, false),
        "hirsel.lock"
    );
    assert_eq!(
        Lock::workspace_name(&tests.workspace, true),
        "hirsel.test.lock"
    );
}
