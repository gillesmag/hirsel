fn package_lock_fixture(root: &str, archive: &str) -> String {
    let version = if archive == "jy" { "1.0.1" } else { "1.0.0" };
    format!(
        "// hirsel.lock: written by hirsel; do not edit.\npkg_v1.Lock(\n    packages: [\n        (\"fixture.test/json@1\", LockRow(\n            kind: Published(\n                version: \"{version}\",\n                root: \"{root}\",\n                source: Archive(\"vendor/{archive}.hpkg\"),\n            ),\n            edges: [],\n        )),\n        (\"local/app@1\", LockRow(\n            kind: Member(\n                version: \"1.0.0\",\n                dir: \".\",\n            ),\n            edges: [\"fixture.test/json@1\", \"std@1\"],\n        )),\n        (\"std@1\", LockRow(\n            kind: Toolchain,\n            edges: [],\n        )),\n    ],\n)\n"
    )
}

#[test]
fn package_l2_stale_locks_are_diffs_of_canonical_rows() {
    let law = PackageLaw::new();
    law.fixture_json();
    for archive in ["jx", "jy"] {
        let path = format!("vendor/{archive}.hpkg");
        law.write(
            &format!("app/{path}"),
            std::fs::read(law.path(&path)).unwrap(),
        );
    }
    let bind = |root: &str, archive: &str| {
        law.app(
            "app",
            &format!(
                r#"dependencies: [
    ("json", Published(
        package: "fixture.test/json",
        major: 1,
        root: "{root}",
        locator: Archive("vendor/{archive}.hpkg"),
        authority: [],
    )),
    ("std", Toolchain(package: "std", major: 1, authority: [])),
],"#
            ),
        );
    };
    let path = law.path("app/hirsel.lock");
    bind(PACKAGE_X, "jx");
    PackageLaw::pass(law.run(&["lock", "app"]));
    let retired = "version = 2\n";
    law.write("app/hirsel.lock", retired);
    for args in [
        ["check", "app", "--frozen"].as_slice(),
        &["check", "app"],
        &["lock", "app"],
    ] {
        PackageLaw::refuse(
            law.run(args),
            "hirsel.lock uses the retired TOML format. Delete hirsel.lock and run `hirsel lock`.",
        );
        assert_eq!(std::fs::read_to_string(&path).unwrap(), retired);
    }
    std::fs::remove_file(&path).unwrap();
    PackageLaw::pass(law.run(&["lock", "app"]));
    let original = package_lock_fixture(PACKAGE_X, "jx");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
    bind(PACKAGE_Y, "jy");
    let diff = format!(
        "  fixture.test/json@1: version 1.0.0 -> 1.0.1\n  fixture.test/json@1: root {PACKAGE_X} -> {PACKAGE_Y}\n  fixture.test/json@1: source archive:vendor/jx.hpkg -> archive:vendor/jy.hpkg"
    );
    PackageLaw::refuse(
        law.run(&["check", "app", "--locked"]),
        &format!("hirsel.lock is stale under --locked:\n{diff}\n{STALE_LOCK_HINT}"),
    );
    assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
    let ordinary = law.run(&["check", "app"]);
    assert_eq!(
        ordinary.2,
        format!("hirsel: updated hirsel.lock:\n{diff}\n")
    );
    PackageLaw::pass(ordinary);
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        package_lock_fixture(PACKAGE_Y, "jy")
    );

    law.write(
        "work/hirsel.hcfg",
        "pkg_v1.Workspace(members: [\"app\", \"util\"])\n",
    );
    law.app("work/app", "dependencies: [(\"util\", Path(package: \"local/util\", major: 1, path: \"../util\", authority: []))],");
    for archive in ["jx", "jy"] {
        let path = format!("vendor/{archive}.hpkg");
        law.write(
            &format!("work/{path}"),
            std::fs::read(law.path(&path)).unwrap(),
        );
    }
    let util = |pin: &str, archive: &str| {
        law.library("work/util", "local/util", "1.0.0", "pub fn one() -> u64 { 1u64 }\n",
            &format!("dependencies: [(\"json\", Published(package: \"fixture.test/json\", major: 1, root: \"{pin}\", locator: Archive(\"../vendor/stale/../{archive}.hpkg\"), authority: []))],"));
    };
    util(PACKAGE_X, "jx");
    PackageLaw::pass(law.run(&["lock", "work"]));
    util(PACKAGE_Y, "jy");
    PackageLaw::refuse(
        law.run(&["check", "work/app", "--locked"]),
        &format!("hirsel.lock is stale under --locked:\n{diff}\n{STALE_LOCK_HINT}"),
    );
}
