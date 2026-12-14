#[test]
fn test_dependencies_are_scoped_to_test_files_and_the_test_lock() {
    let law = PackageLaw::new();
    law.write(
        "work/hirsel.hcfg",
        r#"pkg_v1.Workspace(members: ["app", "support"])"#,
    );
    law.library(
        "work/support",
        "fixture.test/support",
        "1.0.0",
        "pub type Sample = TestMarker(u64) | Empty\npub fn answer() -> u64 { 42u64 }\n",
        "",
    );
    law.app(
        "work/app",
        r#"dependencies: [], tests: Some(Tests(
            sources: [("answer.hirsel", "main")], root_limit: None, grants: [], runs: [],
            dependencies: Some([
                ("probe", Path(package: "fixture.test/support", major: 1,
                    path: "../support", authority: [])),
                ("main", Path(package: "fixture.test/support", major: 1,
                    path: "../support", authority: [])),
                ("option", Path(package: "fixture.test/support", major: 1,
                    path: "../support", authority: [])),
            ]),
        )),"#,
    );
    law.write(
        "work/app/answer.hirsel",
        "@test\nfn answer() -> Result[(), ()] {\n\
            let sample: probe.Sample = TestMarker(probe.answer())\n\
            match sample { TestMarker(n) => { assert(n == 42u64); Ok(()) }, _ => Error(()) }\n\
        }\n",
    );
    law.write(
        "work/app/main.hirsel",
        "type Config { answer: u64 }\n\
         fn own() -> u64 { 42u64 }\n\
         pub fn main() -> Result[(), Exit] {\n\
             let probe = Config(answer: main.own())\n\
             assert(option.is_some(Some(probe.answer)))\n\
             Ok(())\n\
         }\n",
    );
    let production = law.path("work/hirsel.lock");
    let test_lock = law.path("work/hirsel.test.lock");
    let (status, out, err) = law.run(&["lock", "work"]);
    assert_eq!(status, Some(0), "{out}\n{err}");
    let saved = std::fs::read(&production).unwrap();

    let (status, _, err) = law.run(&["check", "work/app", "--locked"]);
    assert_ne!(status, Some(0));
    assert!(
        err.contains("hirsel.test.lock is missing under --locked"),
        "{err}"
    );
    assert!(!test_lock.exists());

    let (status, out, err) = law.run(&["test", "work/app", "--json"]);
    assert_eq!(status, Some(0), "{out}\n{err}");
    let result: serde_json::Value = serde_json::from_str(&out).unwrap();
    let [answer] = result["result"]["tests"].as_array().unwrap().as_slice() else {
        panic!("expected the single test to run: {out}")
    };
    assert_eq!(answer["definition"], "local/app@1/main/answer", "{out}");
    assert_eq!(answer["passed"], true, "{out}");
    assert_eq!(std::fs::read(&production).unwrap(), saved);
    assert!(test_lock.exists());
    let (status, out, err) = law.run(&["check", "work/app", "--locked"]);
    assert_eq!(status, Some(0), "{out}\n{err}");

    law.write(
        "work/app/main.hirsel",
        "pub fn main() -> Result[(), Exit] { let _ = TestMarker(42u64); Ok(()) }\n",
    );
    let (status, _, err) = law.run(&["check", "work/app", "--locked"]);
    assert_ne!(status, Some(0));
    assert!(err.contains("name `TestMarker` was not found"), "{err}");

    law.write(
        "work/app/main.hirsel",
        "pub fn main() -> Result[(), Exit] { assert(probe.answer() == 42u64); Ok(()) }\n",
    );
    for command in ["check", "build"] {
        let (status, out, err) = law.run(&[command, "work/app", "--locked"]);
        assert_ne!(status, Some(0), "{out}\n{err}");
        assert!(err.contains("dependency `probe` is test-only"), "{err}");
    }
}

#[test]
fn staging_a_toolchain_package_checks_only_production_sources_and_bindings() {
    let law = PackageLaw::new();
    let toolchain = |dir: &str, name: &str, fields: &str| {
        law.write(
            &format!("stage/{dir}/hirsel.hcfg"),
            format!(
                "pkg_v1.Package(name: {name:?}, version: \"1.0.0\", charge: ChargeV1, {fields})\n"
            ),
        );
    };
    toolchain(
        "claim_rule",
        "claim_rule",
        r#"sources: [("claim_rule.hirsel", "claim_rule")], dependencies: [],"#,
    );
    law.write(
        "stage/claim_rule/claim_rule.hirsel",
        "pub fn rule() -> u64 { 1u64 }\n",
    );
    law.library(
        "stage/helper",
        "fixture.test/helper",
        "1.0.0",
        "pub fn probe() -> u64 { 7u64 }\n",
        "",
    );
    toolchain(
        "fleet_kernel",
        "fleet_kernel",
        r#"sources: [("kernel.hirsel", "kernel")],
        dependencies: [
            ("claim_rule", Path(package: "claim_rule", major: 1, path: "../claim_rule", authority: [])),
            ("std", Toolchain(package: "std", major: 1, authority: [])),
        ],
        tests: Some(Tests(
            sources: [("kernel_law.hirsel", "kernel")], root_limit: None, grants: [], runs: [],
            dependencies: Some([
                ("helper", Path(package: "fixture.test/helper", major: 1,
                    path: "../helper", authority: [])),
            ]),
        )),"#,
    );
    law.write(
        "stage/fleet_kernel/kernel.hirsel",
        "pub fn rule() -> u64 { claim_rule.rule() }\n",
    );
    law.write(
        "stage/fleet_kernel/kernel_law.hirsel",
        "@test\nfn probe() -> Result[(), ()] { assert(helper.probe() == 7u64); Ok(()) }\n",
    );
    // The same libraries root tools/toolchain-dist/toolchain_programs.py stages.
    let libraries = law.path("libraries");
    std::fs::create_dir_all(libraries.join("programs")).unwrap();
    for name in ["core", "std"] {
        std::os::unix::fs::symlink(law.libraries.join(name), libraries.join(name)).unwrap();
    }
    for name in ["claim_rule", "fleet_kernel"] {
        let staged = law.path(&format!("stage/{name}"));
        std::os::unix::fs::symlink(staged, libraries.join("programs").join(name)).unwrap();
    }
    let package = law.path("stage/fleet_kernel");
    let stage = || {
        law.tool(&[
            "--stage-toolchain-package",
            package.to_str().unwrap(),
            libraries.to_str().unwrap(),
        ])
    };
    let manifest = package.join("hirsel.hcfg");
    let original = std::fs::read(&manifest).unwrap();
    law.write("stage/fleet_kernel/hirsel.hcfg", PackageLaw::pass(stage()));

    PackageLaw::pass(law.run(&[
        "pack",
        "stage/fleet_kernel",
        "--libraries",
        libraries.to_str().unwrap(),
        "--output",
        "kernel.hpkg",
    ]));
    let bytes = std::fs::read(law.path("kernel.hpkg")).unwrap();
    let archive =
        hirsel_pkg::package_content::PackageArchive::decode_as(bytes.into(), true).unwrap();
    let head = &archive.entries[&archive.head].content;
    assert_eq!(
        head.files.keys().map(String::as_str).collect::<Vec<_>>(),
        ["kernel.hirsel"]
    );
    assert_eq!(
        head.bindings.keys().map(String::as_str).collect::<Vec<_>>(),
        ["claim_rule", "std"]
    );
    assert!(
        archive
            .entries
            .values()
            .all(|entry| entry.content.id.name != "fixture.test/helper")
    );

    std::fs::write(&manifest, original).unwrap();
    law.write(
        "stage/fleet_kernel/kernel.hirsel",
        "pub fn rule() -> u64 { helper.probe() }\n",
    );
    let (status, out, err) = stage();
    assert_ne!(status, Some(0), "{out}\n{err}");
    assert!(err.contains("LANG-7"), "{err}");
}
