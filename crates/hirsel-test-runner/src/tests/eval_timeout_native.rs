/// Law (cli.md, "Test engines"): `--test-timeout` bounds `eval` execution
/// wall-clock time (excluding check and lowering) and produces the same timeout
/// verdict and failure fields as native engines.
#[test]
fn test_cli_eval_test_timeout_matches_native_verdict() {
    let law = PackageLaw::new();
    let driver = hirsel_native_fixtures::ClosedTestDriver::install(&law);
    law.manifest(
        "app",
        "local/app",
        "1.0.0",
        r#"sources: [("main.hirsel", "main")], dependencies: [],
tests: Some(Tests(sources: [], root_limit: Some(1048576), grants: [], runs: [])),"#,
    );
    law.write(
        "app/main.hirsel",
        r#"
@test
fn spins() -> Result[(), ()] {
    let mut n: u64 = 0
    while n != 1u64 {
        n = int.wrapping_add(n, 2u64)
    }
    Ok(())
}

@test
fn fast() -> Result[(), ()] {
    assert(2u64 + 2 == 4)
    Ok(())
}
"#,
    );
    let cache = law.path("passes");
    let (status, stdout, stderr) = driver.run(
        &law,
        &[
            "test",
            "app",
            "--backend",
            "eval,cranelift",
            "--test-timeout",
            "1",
            "--test-cache",
            cache.to_str().unwrap(),
            "--json",
        ],
    );
    assert_eq!(status, Some(1), "{stdout}\n{stderr}");
    let report = serde_json::from_str::<serde_json::Value>(&stdout).unwrap()["result"].take();
    assert_eq!(
        report["summary"],
        serde_json::json!({"passed": 2, "failed": 0, "timed_out": 2, "cached": 0, "not_run": 0}),
        "{report}"
    );
    let row = |test: &str, engine: &str| {
        let definition = format!("local/app@1/main/{test}");
        report["tests"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["definition"] == definition && row["engine"] == engine)
            .unwrap_or_else(|| panic!("missing {test} on {engine}: {report}"))
            .clone()
    };
    let eval_timeout = row("spins", "eval");
    let native_timeout = row("spins", "cranelift");
    for (label, row) in [("eval", &eval_timeout), ("cranelift", &native_timeout)] {
        assert_eq!(row["passed"], false, "{label}: {row}");
        assert_eq!(row["timed_out"], true, "{label}: {row}");
        assert_eq!(row["source"], "executed", "{label}: {row}");
        assert!(row["status"].is_null(), "{label}: {row}");
        assert_eq!(
            row["failure"],
            serde_json::json!({"kind": "timed_out", "site": null, "detail": null}),
            "{label}: {row}"
        );
        let wall_ms = row["wall_ms"].as_f64().unwrap();
        assert!(wall_ms >= 900.0 && wall_ms < 15000.0, "{label}: {row}");
    }
    let eval_repro = shell_words(eval_timeout["repro"].as_str().unwrap());
    let at = eval_repro
        .iter()
        .position(|word| word == "--backend")
        .unwrap();
    assert_eq!(eval_repro[at + 1], "eval", "{eval_timeout}");
    assert!(
        eval_repro.windows(2).any(|w| w == ["--test-timeout", "1"]),
        "{eval_timeout}"
    );
    for engine in ["eval", "cranelift"] {
        let fast = row("fast", engine);
        assert_eq!(fast["passed"], true, "{engine}: {fast}");
        assert_eq!(fast["timed_out"], false, "{engine}: {fast}");
    }

    // Terminal output on `eval` alone reports `execution timed out` and counts
    // the timed-out run identically to native while still running later tests.
    let (status, stdout, stderr) = driver.run(
        &law,
        &[
            "test",
            "app",
            "--backend",
            "eval",
            "--test-timeout",
            "1",
            "--test-cache",
            cache.to_str().unwrap(),
        ],
    );
    assert_eq!(status, Some(1), "{stdout}\n{stderr}");
    assert!(
        stdout.contains("fail executed local/app@1/main/spins: execution timed out"),
        "{stdout}"
    );
    assert!(
        stdout.contains("pass executed local/app@1/main/fast"),
        "{stdout}"
    );
    assert!(
        stdout.contains("test result: 1 passed, 0 failed, 1 timed out, 0 cached, 0 not run"),
        "{stdout}"
    );
}
