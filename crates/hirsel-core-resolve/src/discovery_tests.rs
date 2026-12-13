use super::*;
use hirsel_core_ids::PackageId;
use hirsel_core_syntax::Symbols;

fn package(name: &str) -> PackageId {
    PackageId {
        name: name.into(),
        version: "1".into(),
    }
}

#[test]
fn sem_10_scoped_package_schema_paths_keep_the_whole_name() {
    let path = |name: &str, module: &str| {
        let d = codec_derive(&package(name), &[module.into()], true)
            .expect("a package over std derives");
        d.path
    };
    assert_eq!(
        format!("{}.Row", path("hirsel.ai/sqlite", "sqlite")),
        "hirsel.ai/sqlite.sqlite.Row"
    );
    assert_eq!(path("a.test/json", "json"), "a.test/json.json");
    assert_ne!(path("a.test/json", "json"), path("b.test/json", "json"));
}

#[test]
fn inputs_naming_an_unlisted_dependency_are_refused_not_indexed() {
    let manifest = |package: PackageId, dependencies: Vec<PackageId>| PackageManifest {
        comptime: Default::default(),
        package,
        sources: vec![],
        dependencies,
        namespace: None,
        toolchain: false,
    };
    let manifests = [
        manifest(package("core"), vec![]),
        manifest(package("hirsel.ai/jwtbind"), vec![package("core")]),
        manifest(
            package("hirsel.ai/store_crash"),
            vec![package("core"), package("jwtbind")],
        ),
    ];
    let mut symbols = Symbols::default();
    for m in &manifests {
        m.intern(&mut symbols);
    }
    let mut index = NameIndex::new(std::sync::Arc::new(symbols));
    let refusal = index.add_manifests(&manifests).unwrap_err();
    assert_eq!(
        refusal,
        UnboundDependency {
            package: package("hirsel.ai/store_crash"),
            dependency: package("jwtbind"),
        }
    );
}
