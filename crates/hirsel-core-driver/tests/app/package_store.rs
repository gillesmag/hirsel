use super::*;
use hirsel_pkg::{
    package_content::{Content, Id, Source},
    package_manifest::name::Version,
    package_store::Transport,
};
use hirsel_pkg_registry::package_sources::PackageSources;
use std::collections::BTreeMap;

#[test]
fn app_discovery_honors_custom_package_store() {
    let stores = tempfile::tempdir().unwrap();
    let custom_store = stores.path().join("custom-store");
    let empty_store = stores.path().join("empty-store");
    let sources =
        PackageSources::with_transport(Some(custom_store.clone()), Transport::offline()).unwrap();

    let id = Id {
        name: "fixture.test/helper".into(),
        major: 1,
    };
    let content = Content {
        assets: Default::default(),
        id: id.clone(),
        version: Version::parse("1.0.0").unwrap(),
        min_hirsel: hirsel_core_ids::hirsel_version::Core::minimum_base(),
        comptime: Default::default(),
        bindings: BTreeMap::new(),
        foreign: BTreeMap::new(),
        files: BTreeMap::from([(
            "api.hirsel".into(),
            Source {
                module: vec!["api".into()],
                bytes: "pub fn label() -> String { \"svc\" }\n".into(),
            },
        )]),
    };
    let (root, encoded) = content.inventory().unwrap().encode().unwrap();
    sources.cache.install_entry(root, &encoded).unwrap();

    let p = Project(tempfile::tempdir().unwrap());
    p.write(
        "hirsel.hcfg",
        &format!(
            r#"pkg_v1.Package(
                name: "local/demo",
                version: "1.0.0",
                min_hirsel: "0.4.4",
                charge: ChargeV1,
                sources: [("src/main.hirsel", "main")],
                dependencies: [("helper", Published(package: "{}", major: 1, root: "{root}", locator: Store, authority: []))],
                program: Some(Program(grants: Some([]))),
            )"#,
            id.name
        ),
    );
    p.write("src/main.hirsel", "pub fn main() {}\n");
    p.write(
        "app.hirsel",
        r#"pub fn compose() -> app.App {
    let svc = app.place(helper.api.label(), ".")
    app.new("demo", [app.host(svc)])
}"#,
    );

    let empty = PackageSources::with_transport(Some(empty_store), Transport::offline()).unwrap();
    let missing = discover_with_sources(p.0.path(), Path::new("."), empty)
        .err()
        .expect("empty package store must fail discovery");
    assert_eq!(missing.category, "APP-PACKAGE", "{missing}");

    let Discovery::Composition(capture) =
        discover_with_sources(p.0.path(), Path::new("."), sources).unwrap()
    else {
        panic!("expected composition");
    };
    assert_eq!(capture.resolution().store.cache.path(), custom_store);

    let mut eval = evaluator();
    let plan = eval
        .check(&capture, &request(Command::Inspect, &[]))
        .unwrap();
    assert_eq!(plan.release.roots, ["svc"]);
    eval.revalidate(&plan).unwrap();
}
