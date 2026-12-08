/// The same sparse history drives list, explain, revision comparison and execution.
#[test]
fn test_cli_failed_selects_ordered_instances() {
    use serde_json::{Value, json};
    use std::os::unix::ffi::OsStrExt;

    let law = PackageLaw::new();
    let driver = hirsel_native_fixtures::ClosedTestDriver::install(&law);
    law.manifest("app", "local/app", "1.0.0",
        "sources: [(\"main.hirsel\", \"main\")], dependencies: [(\"std\", Toolchain(package: \"std\", major: 1, authority: []))], tests: Some(Tests(sources: [], root_limit: Some(1048576), grants: [], runs: [])),",
    );
    let a_and_fresh = "@test fn a() -> Result[(), ()] { Ok(()) }\n@test fn fresh() -> Result[(), ()] { Ok(()) }\n";
    law.write("app/main.hirsel", a_and_fresh);
    let git = |args: &[&str]| {
        let out = std::process::Command::new("git")
            .args(args)
            .current_dir(law.dir.path())
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}: {out:?}");
        String::from_utf8(out.stdout).unwrap()
    };
    let (status, out, err) = driver.run(
        &law,
        &[
            "lock",
            "app",
            "--libraries",
            law.libraries.to_str().unwrap(),
        ],
    );
    assert_eq!(status, Some(0), "{out}\n{err}");
    git(&["init", "-q"]);
    git(&["add", "--", "app"]);
    git(&["update-ref", "refs/tags/base", git(&["write-tree"]).trim()]);
    law.write(
        "app/main.hirsel",
        format!("{a_and_fresh}@test fn b() -> Result[(), ()] {{ Ok(()) }}\n"),
    );
    let scope = law.path("app").canonicalize().unwrap();
    let path = law.path("passes");
    let store = super::TestCache::open(&path).unwrap();
    let (a, b, deleted, fresh) = (
        "local/app@1/main/a",
        "local/app@1/main/b",
        "local/app@1/main/deleted",
        "local/app@1/main/fresh",
    );
    let seed_history = |second| {
        store.record_result_rows(&scope, &[(b, Some(9)), (a, Some(2)), (b, Some(second)), (a, None), (b, Some(9)), (deleted, Some(1))]
            .map(|(definition, seed)| json!({"definition": definition, "seed": seed, "passed": false}))).unwrap();
        hirsel_store::commit_all().unwrap();
    };
    let history = || {
        let key = ContentHash::of_parts("hirsel.test-failures.v1", [scope.as_os_str().as_bytes()]);
        hirsel_store::Store::flat_reader(&path)
            .get_current_bounded(key, 1 << 20)
            .unwrap()
            .unwrap()
    };
    let invoke = |extra: &[&str]| {
        let mut args = vec![
            "test",
            "app",
            "--failed",
            "--test-cache",
            path.to_str().unwrap(),
            "--json",
        ];
        args.extend(extra);
        driver.run(&law, &args)
    };
    let run = |extra: &[&str], expected| {
        let (status, out, err) = invoke(extra);
        assert_eq!(status, Some(expected), "{extra:?}: {out}\n{err}");
        serde_json::from_str::<Value>(&out).unwrap()["result"].take()
    };
    let rows = |payload: &Value, field: &str| {
        Value::Array(
            payload["tests"]
                .as_array()
                .unwrap()
                .iter()
                .map(|row| json!([row[field], row["seed"]]))
                .collect(),
        )
    };
    seed_history(11);
    let before = history();
    let expected = json!([[b, 9], [a, 2], [b, 11], [a, null]]);
    assert_eq!(rows(&run(&["--list"], 0), "definition"), expected);
    let plan = run(&["--explain"], 0);
    assert_eq!(rows(&plan, "test"), expected);
    let revision = run(&["--explain", "--since", "base"], 0);
    assert_eq!(rows(&revision, "test"), expected);
    assert_eq!(revision["tests"][0]["changes"], json!([{"test": "added"}]));
    assert_eq!(revision["tests"][2]["changes"], json!([{"test": "added"}]));
    for index in [1, 3] {
        let changes = revision["tests"][index]["changes"].as_array().unwrap();
        assert!(!changes.contains(&json!({"test": "added"})), "{revision}");
    }
    assert!(plan["tests"][1]["key"].is_string());
    assert_ne!(plan["tests"][1]["key"], plan["tests"][3]["key"]);
    let only_a = ["--exact", a, "--filter", "/a"];
    assert_eq!(
        rows(
            &run(&[only_a.as_slice(), &["--list"]].concat(), 0),
            "definition"
        ),
        json!([[a, 2], [a, null]])
    );
    assert_eq!(run(&["--exact", fresh, "--list"], 0)["tests"], json!([]));
    assert_eq!(run(&["--exact", fresh, "--explain"], 0)["tests"], json!([]));
    assert_eq!(invoke(&["--exact", fresh]).0, Some(2));
    for (extra, wanted) in [
        (vec!["--exact", deleted, "--list"], deleted),
        (
            vec!["--exact", a, "--filter", "/a", "--filter", "/b", "--list"],
            "/b",
        ),
    ] {
        let (status, out, err) = invoke(&extra);
        assert_eq!(status, Some(2), "{out}\n{err}");
        assert!(format!("{out}{err}").contains(wanted), "{out}\n{err}");
    }
    assert_eq!(history(), before);
    seed_history(12);
    let delta = run(
        &["--explain", "--since", plan["snapshot"].as_str().unwrap()],
        0,
    );
    assert_eq!(delta["removed"], json!([{"test": b, "seed": 11}]));
    assert_eq!(delta["tests"][2]["changes"], json!([{"test": "added"}]));
    assert_eq!(delta["tests"][3]["changes"], json!([]));
    assert_eq!(
        rows(&run(&only_a, 0), "definition"),
        json!([[a, 2], [a, null]])
    );
    assert_eq!(
        store.failures(&scope),
        [
            (b.to_owned(), Some(9)),
            (b.to_owned(), Some(12)),
            (deleted.to_owned(), Some(1))
        ]
    );
    assert_eq!(rows(&run(&[], 0), "definition"), json!([[b, 9], [b, 12]]));
}
