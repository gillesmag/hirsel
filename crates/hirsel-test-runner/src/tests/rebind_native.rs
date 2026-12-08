#[test]
#[ignore = "explicit native integration target"]
fn rebind_dir_test_is_read_only_live_and_local() {
    let law = PackageLaw::new();
    law.write("fixed/sentinel", "F");
    law.write("extra/sentinel", "E");
    law.write("old/sentinel", "O");
    law.write("new/sentinel", "N");
    let fixed = law.path("fixed");
    let old = law.path("old");
    let new = law.path("new");
    let binding = format!("input={}", new.display());
    let manifest = |slots: &str| {
        law.manifest("app", "local/app", "1.0.0", &format!(
            "sources: [(\"main.hirsel\", \"main\")], dependencies: [], tests: Some(Tests(sources: [], root_limit: Some(1048576), grants: [{slots}], runs: [])),"
        ));
    };
    let physical = format!("ReadOnlyDir({fixed:?}), ReadOnlyDir({old:?})");
    manifest(&physical);
    law.write(
        "app/main.hirsel",
        r#"
fn sentinel(d: Dir) -> u8 waits {
    let mut file = result.unwrap(host.open(d, "sentinel", Read))
    let mut data: Bytes = list.with_capacity(1)
    assert(result.unwrap(host.read(mut file, mut data)) == 1)
    result.unwrap(host.close(take file))
    data[0]
}
@test
fn read_input(fixed: Dir, extra: Dir, input: Dir) -> Result[(), ()] waits {
    assert(sentinel(fixed) == b'F')
    assert(sentinel(extra) == b'E')
    match host.open(input, "must-not-write", CreateNew) {
        Ok(file) => {
            result.unwrap(host.close(take file))
            fail("rebound read-only directory allowed a write")
        },
        Error(Denied) => {},
        Error(_) => fail("expected a denied write")
    }
    if sentinel(input) == b'N' { Ok(()) } else { Error(()) }
}
@test
fn needs_exec(fixed: Dir, extra: Dir, input: Dir, e: Exec) -> Result[(), ()] { Ok(()) }
"#,
    );
    let exact = "local/app@1/main/read_input";
    let fixture = format!("extra={}", law.path("extra").display());
    let args = [
        "test",
        "app",
        "--exact",
        exact,
        "--fixture",
        &fixture,
        "--rebind-dir",
        &binding,
        "--json",
    ];
    let run = |args: &[&str], expected| {
        let (status, stdout, stderr) = law.run(args);
        assert_eq!(status, Some(expected), "{args:?}: {stdout}\n{stderr}");
        serde_json::from_str::<serde_json::Value>(&stdout).unwrap()
    };
    let receipt = serde_json::json!([{
        "definition": exact, "parameter": "input", "old_root": old, "new_root": new, "rights": "read_only",
    }]);
    let mut explain = args.to_vec();
    explain.push("--explain");
    let plan = run(&explain, 0);
    assert_eq!(plan["result"]["rebindings"], receipt);
    let row = &plan["result"]["tests"][0];
    assert_eq!(row["action"], "execute", "{plan}");
    assert_eq!(row["reason"], "live rebound directory", "{plan}");
    assert!(row["key"].is_null(), "{plan}");
    let pass = run(&args, 0);
    assert_eq!(pass["result"]["rebindings"], receipt);
    assert_eq!(pass["result"]["tests"][0]["source"], "executed");
    law.write("new/sentinel", "X");
    let failure = run(&args, 1);
    let row = &failure["result"]["tests"][0];
    assert_eq!(row["source"], "executed");
    assert_eq!(row["status"], 1, "{row}");
    let repro = row["repro"].as_str().unwrap();
    assert!(
        repro.contains("--rebind-dir") && repro.contains(&binding),
        "{row}"
    );
    law.write("new/sentinel", "N");
    assert_eq!(run(&args, 0)["result"]["tests"][0]["source"], "executed");
    assert_eq!(
        run(
            &[
                "test",
                "app",
                "--exact",
                exact,
                "--fixture",
                &fixture,
                "--json"
            ],
            1
        )["result"]["tests"][0]["status"],
        1
    );

    let refuse = |extra: &[&str], reason| {
        let mut args = args[..args.len() - 1].to_vec();
        args.extend(extra);
        let (status, stdout, stderr) = law.run(&args);
        assert_eq!(status, Some(2), "{args:?}: {stdout}\n{stderr}");
        assert!(stderr.contains(reason), "{args:?}: {stderr}");
    };
    refuse(&["--fixture", &binding], "conflicts with --fixture");
    refuse(&["--remote", "https://not-contacted.invalid"], "--remote");
    refuse(&["--replay"], "--replay");
    refuse(&["--link-only"], "--link-only");
    refuse(&["--workspace"], "--workspace");
    refuse(&["--exact", "local/app@1/main/needs_exec"], "one --exact");
    let (status, stdout, stderr) = law.run(&["test", "app", "--rebind-dir", &binding]);
    assert_eq!(status, Some(2), "{stdout}\n{stderr}");
    assert!(stderr.contains("--exact"), "{stderr}");
    manifest(&format!(
        "ReadOnlyDir({fixed:?}), ScopedDir(kind: CacheDir, app: \"rebind\")"
    ));
    refuse(&[], "scoped or simulated");
    manifest(&format!(
        "{physical}, Exec(policy: \"profiles.hcfg\", profiles: [\"tool\"])"
    ));
    explain[3] = "local/app@1/main/needs_exec";
    let denied = run(&explain, 1);
    assert!(
        denied["result"]["tests"][0]["reason"]
            .as_str()
            .unwrap()
            .contains("not granted: Exec[tool]"),
        "{denied}"
    );
    assert!(!new.join("must-not-write").exists());
    assert!(!old.join("must-not-write").exists());
}
