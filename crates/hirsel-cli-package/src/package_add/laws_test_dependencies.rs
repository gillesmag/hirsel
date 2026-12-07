/// A test file and production file share `main`, but only the test can name
/// `probe`. The test lock must neither satisfy nor change the production lock.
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
