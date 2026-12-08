/// A printed tape is a report artifact, not the last result for a test and seed.
#[test]
fn debug_keeps_failing_tapes_that_replay_the_failure() {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    let law = PackageLaw::new();
    let driver = hirsel_native_fixtures::ClosedTestDriver::install(&law);
    law.app(
        "app",
        "dependencies: [], tests: Some(Tests(sources: [], root_limit: Some(67108864), grants: [], runs: [])),",
    );
    let source = |expected: &str| {
        format!(
            "@test fn sums() -> Result[(), ()] {{\n    assert(1u64 + 1u64 == {expected})\n    Ok(())\n}}\n"
        )
    };
    law.write("app/main.hirsel", source("3u64"));
    let cache = law.path("debug-cache");
    let debug = [
        "test",
        "app",
        "--debug",
        "--json",
        "--sim",
        "--seeds",
        "10",
        "-j",
        "2",
        "--backend",
        "cranelift",
        "--test-cache",
        cache.to_str().unwrap(),
    ];
    let run = |args: &[&str], expected| {
        let (status, stdout, stderr) = driver.run(&law, args);
        assert_eq!(status, Some(expected), "{stdout}\n{stderr}");
        let mut json: serde_json::Value = serde_json::from_str(&stdout).unwrap();
        json["result"]["tests"].take().as_array().unwrap().clone()
    };
    let rows = run(&debug, 1);
    assert_eq!(rows.len(), 10, "{rows:?}");
    let paths = rows
        .iter()
        .enumerate()
        .map(|(ordinal, row)| {
            assert_eq!(row["passed"], false, "{row}");
            assert_eq!(row["seed"], ordinal as u64, "{row}");
            assert_eq!(row["engine"], "cranelift", "{row}");
            let path = PathBuf::from(row["tape"].as_str().unwrap_or_else(|| panic!("{row}")));
            assert!(
                path.is_absolute() && path.starts_with(cache.join("test-reports")),
                "{path:?}"
            );
            assert_eq!(
                path.file_name().unwrap(),
                format!("{ordinal}.tape").as_str()
            );
            assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o077, 0);
            assert!(
                row["tape_release"]
                    .as_str()
                    .unwrap()
                    .contains("cache gc --test-reports --test-cache")
            );
            path
        })
        .collect::<Vec<_>>();
    assert!(paths.iter().all(|path| path.parent() == paths[0].parent()));
    let originals = paths
        .iter()
        .map(|path| fs::read(path).unwrap())
        .collect::<Vec<_>>();
    let replay = |row: &serde_json::Value| {
        row["replay"]
            .as_str()
            .unwrap()
            .split_whitespace()
            .skip(1)
            .map(str::to_owned)
            .chain(
                law.request_args(&["test", "--debug"], "packages")
                    .into_iter()
                    .skip(2),
            )
            .collect::<Vec<_>>()
    };
    for row in [&rows[0], &rows[9]] {
        let (status, out, err) = driver.run_exact(&law, &replay(row));
        assert_eq!(status, Some(0), "{out}\n{err}"); // Sealed at the recorded failure.
    }

    let single = [
        "test",
        "app",
        "--debug",
        "--json",
        "--seed",
        "0",
        "-j",
        "1",
        "--backend",
        "cranelift",
        "--test-cache",
        cache.to_str().unwrap(),
    ];
    let (left, right) = std::thread::scope(|scope| {
        let left = scope.spawn(|| run(&single, 1));
        let right = run(&single, 1);
        (left.join().unwrap(), right)
    });
    assert_ne!(left[0]["tape"], right[0]["tape"]);
    for row in [&left[0], &right[0]] {
        let path = PathBuf::from(row["tape"].as_str().unwrap());
        assert_ne!(path.parent(), paths[0].parent());
        assert!(path.is_file(), "{path:?}");
    }

    let one = |cap: usize| {
        let cap = cap.to_string();
        let mut args = single.to_vec();
        args.extend(["--debug-report-bytes", &cap]);
        run(&args, 1).remove(0)
    };
    let exact = one(originals[0].len());
    assert_eq!(
        fs::metadata(exact["tape"].as_str().unwrap()).unwrap().len(),
        originals[0].len() as u64
    );
    for (cap, reason) in [
        (originals[0].len() - 1, "debug tape byte limit was exceeded"),
        (0, "debug report byte limit is exhausted"),
    ] {
        let row = one(cap);
        // A recording build may report a numeric site; the failure itself
        // must survive even when no recorder starts.
        for field in [
            "definition",
            "seed",
            "engine",
            "passed",
            "status",
            "timed_out",
        ] {
            assert_eq!(row[field], exact[field], "{field}: {row}");
        }
        for field in ["kind", "detail"] {
            assert_eq!(
                row["failure"][field], exact["failure"][field],
                "{field}: {row}"
            );
        }
        assert_eq!(row["tape"], serde_json::Value::Null, "{row}");
        assert!(
            row["tape_unrecorded"].as_str().unwrap().contains(reason),
            "{row}"
        );
        assert!(row.get("replay").is_none(), "{row}");
    }
    let cap = originals[0].len().to_string();
    let mut bounded = debug.to_vec();
    bounded.extend(["--debug-report-bytes", &cap]);
    let bounded = run(&bounded, 1);
    assert!(bounded[0]["tape"].is_string(), "{:?}", bounded[0]);
    assert!(
        bounded[1..]
            .iter()
            .all(|row| row["tape"].is_null() && row["tape_unrecorded"].is_string())
    );

    law.write("app/main.hirsel", source("2u64"));
    let (status, out, err) = driver.run_exact(&law, &replay(&rows[9]));
    assert_eq!(status, Some(1), "{out}\n{err}");
    assert!(out.contains("replay: "), "{out}\n{err}");
    assert_eq!(run(&single, 0)[0]["source"], "executed");
    assert_eq!(run(&single, 0)[0]["source"], "cached");
    for (path, bytes) in paths.iter().zip(&originals) {
        assert_eq!(&fs::read(path).unwrap(), bytes, "{path:?}");
    }
    let release = rows[0]["tape_release"]
        .as_str()
        .unwrap()
        .split_whitespace()
        .skip(1)
        .map(str::to_owned)
        .collect::<Vec<_>>();
    let (status, out, err) = driver.run_exact(&law, &release);
    assert_eq!(status, Some(0), "{out}\n{err}");
    assert!(out.contains("test reports removed"), "{out}");
    assert!(paths.iter().all(|path| !path.exists()));
}

/// Refusing a recording is not a refusal to execute the test.
#[test]
fn debug_unwritable_report_and_timeout_preserve_the_row() {
    let law = PackageLaw::new();
    let driver = hirsel_native_fixtures::ClosedTestDriver::install(&law);
    law.app("app", "dependencies: [], tests: Some(Tests(sources: [], root_limit: Some(67108864), grants: [], runs: [])),");
    let cache = law.path("debug-cache");
    std::fs::create_dir(&cache).unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&cache, std::fs::Permissions::from_mode(0o700)).unwrap();
    // The report directory cannot be opened or replaced as a directory.
    std::fs::write(cache.join("test-reports"), b"occupied").unwrap();
    let args = [
        "test",
        "app",
        "--debug",
        "--json",
        "--test-cache",
        cache.to_str().unwrap(),
        "-j",
        "1",
        "--test-timeout",
        "1",
    ];
    let run = || {
        let (status, stdout, stderr) = driver.run(&law, &args);
        assert_eq!(status, Some(1), "{stdout}\n{stderr}");
        let mut report: serde_json::Value = serde_json::from_str(&stdout).unwrap();
        let row = report["result"]["tests"][0].take();
        assert!(
            row["tape"].is_null() && row["tape_unrecorded"].is_string(),
            "{row}"
        );
        assert!(row.get("replay").is_none(), "{row}");
        row
    };
    law.write(
        "app/main.hirsel",
        "@test fn a() -> Result[(), ()] { fail(\"still executed\") }\n",
    );
    let failed = run();
    assert_eq!(failed["failure"]["detail"], "still executed", "{failed}");
    assert_eq!(
        std::fs::read(cache.join("test-reports")).unwrap(),
        b"occupied"
    );
    std::fs::remove_file(cache.join("test-reports")).unwrap();
    law.write(
        "app/main.hirsel",
        "@test fn a() -> Result[(), ()] { loop {} }\n",
    );
    let timed_out = run();
    assert_eq!(timed_out["timed_out"], true, "{timed_out}");
    assert!(
        timed_out["tape_unrecorded"]
            .as_str()
            .unwrap()
            .contains("timed out"),
        "{timed_out}"
    );
}

#[test]
fn debug_workspace_shares_report_and_budget_in_member_order() {
    let law = PackageLaw::new();
    let driver = hirsel_native_fixtures::ClosedTestDriver::install(&law);
    for member in ["a", "b"] {
        law.library(
            &format!("work/{member}"),
            &format!("local/{member}"),
            "1.0.0",
            "pub fn value() -> u64 { 1u64 }\n",
            r#"dependencies: [], tests: Some(Tests(sources: [("checks.hirsel", "checks")],
                root_limit: Some(67108864), grants: [], runs: []))"#,
        );
        law.write(
            &format!("work/{member}/checks.hirsel"),
            "@test fn verdict() -> Result[(), ()] { fail(\"failed on purpose\") }\n",
        );
    }
    law.write(
        "work/hirsel.hcfg",
        r#"pkg_v1.Workspace(members: ["b", "a"])"#,
    );
    let cache = law.path("debug-reports");
    let run = |extra: &[&str]| {
        let mut args = vec![
            "test",
            "--workspace",
            "work",
            "--debug",
            "--json",
            "--backend",
            "cranelift",
            "--test-cache",
            cache.to_str().unwrap(),
            "-j",
            "1",
        ];
        args.extend_from_slice(extra);
        let (status, stdout, stderr) = driver.run(&law, &args);
        assert_eq!(status, Some(1), "{stdout}\n{stderr}");
        let value: serde_json::Value = serde_json::from_str(&stdout).unwrap();
        [
            value["result"]["members"][0]["tests"][0].clone(),
            value["result"]["members"][1]["tests"][0].clone(),
        ]
    };
    let [b, a] = run(&[]);
    assert_eq!(b["member"], "b", "{b}");
    assert_eq!(a["member"], "a", "{a}");
    let b_path = std::path::Path::new(b["tape"].as_str().unwrap());
    let a_path = std::path::Path::new(a["tape"].as_str().unwrap());
    assert_eq!(b_path.parent(), a_path.parent());
    assert_eq!(b_path.file_name().unwrap(), "0.tape");
    assert_eq!(a_path.file_name().unwrap(), "1.tape");
    let limit = std::fs::metadata(b_path).unwrap().len().to_string();
    let [b, a] = run(&["--debug-report-bytes", &limit]);
    assert!(b["tape"].is_string(), "{b}");
    assert_eq!(a["tape"], serde_json::Value::Null, "{a}");
    assert!(
        a["tape_unrecorded"]
            .as_str()
            .unwrap()
            .contains("report byte limit"),
        "{a}"
    );
}

/// D5 S3 law: a guest that prints misleading PROG-3 lines (`Fail(...) at ...`,
/// `run stop: ...`, `error: ...`) to stderr cannot spoof `test --json` failure
/// records or top-level envelope diagnostics because outcomes flow exclusively
/// through the typed `HIRSEL_OUTCOME_FD` channel.
#[test]
fn misleading_stderr_never_spoofs_typed_outcome_record() {
    let law = PackageLaw::new();
    let driver = hirsel_native_fixtures::ClosedTestDriver::install(&law);
    law.app(
        "app",
        "dependencies: [], tests: Some(Tests(sources: [], root_limit: Some(67108864), grants: [Stderr], runs: [])),",
    );
    law.write(
        "app/main.hirsel",
        r#"@test
fn spoof_before_fail(err: Stderr) -> Result[(), ()] waits {
    result.unwrap(stderr.write(err, "Fail(\"spoofed\") at fake.hirsel:1:1\nrun stop: Fake\nerror: fake\n"))
    fail("real_typed_failure")
}

@test
fn spoof_before_exit(err: Stderr) -> Result[(), Exit] waits {
    result.unwrap(stderr.write(err, "error: spoofed_error\nFail(\"spoofed\") at fake.hirsel:1:1\n"))
    Error(Exit(status: 7u8))
}

@test
fn spoof_before_main_error(err: Stderr) -> Result[(), String] waits {
    result.unwrap(stderr.write(err, "Fail(\"spoofed\") at fake.hirsel:1:1\n"))
    Error("real_main_error")
}
"#,
    );
    let (status, stdout, stderr) =
        driver.run(&law, &["test", "app", "--json", "--rerun", "-j", "1"]);
    assert_eq!(status, Some(1), "{stdout}\n{stderr}");
    let env: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(env["v"], 2, "{env}");
    assert_eq!(env["command"], "test", "{env}");
    assert_eq!(env["error"]["code"], "test_failed", "{env}");
    let rows = env["result"]["tests"].as_array().unwrap();
    assert_eq!(rows.len(), 3, "{env}");

    let row = |suffix: &str| {
        rows.iter()
            .find(|r| r["definition"].as_str().unwrap().ends_with(suffix))
            .unwrap()
    };

    let f = row("/spoof_before_fail");
    assert_eq!(f["failure"]["kind"], "Fail", "{f}");
    assert_eq!(f["failure"]["detail"], "real_typed_failure", "{f}");
    assert!(
        f["failure"]["site"]
            .as_str()
            .unwrap()
            .contains("main.hirsel:"),
        "{f}"
    );
    assert!(f["failure"].get("causes").is_none(), "{f}");

    let e = row("/spoof_before_exit");
    assert_eq!(e["failure"]["kind"], "exit", "{e}");
    assert_eq!(e["failure"]["detail"], "status 7", "{e}");

    let m = row("/spoof_before_main_error");
    assert_eq!(m["failure"]["kind"], "error", "{m}");
    assert_eq!(m["failure"]["detail"], "\"real_main_error\"", "{m}");

    let diags = env["diagnostics"].as_array().unwrap();
    assert_eq!(diags.len(), 3, "{env}");
    assert!(
        !serde_json::to_string(diags).unwrap().contains("spoofed"),
        "spoofed stderr leaked into diagnostics: {env}"
    );
}
