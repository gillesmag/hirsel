use hirsel_native_fixtures::PackageLaw;
use std::process::Command;

hirsel_guard::install!();

#[test]
fn test_cli_fail_each_io_reproduces_mishandled_refusal() {
    let law = PackageLaw::new();
    law.manifest(
        "app",
        "local/app",
        "1.0.0",
        "sources: [(\"main.hirsel\", \"main\")], dependencies: [], tests: Some(Tests(sources: [], root_limit: Some(1048576), grants: [Dir(\".\")], runs: [])),",
    );
    law.write(
        "app/main.hirsel",
        r#"
@test
fn good(d: Dir) -> Result[(), ()] waits {
    match host.mkdir(d, "first") {
        Ok(()) => (),
        Error(Other(_)) => (),
        Error(_) => fail("unexpected I/O error"),
    }
    Ok(())
}
@test
fn bad(d: Dir) -> Result[(), ()] waits {
    if let Error(_) = host.mkdir(d, "first") {
        return Ok(())
    }
    if let Error(_) = host.mkdir(d, "second") {
        fail("second directory creation was refused")
    }
    Ok(())
}
"#,
    );
    let rows = |mut command: Command, expected| {
        let output = command
            .current_dir(law.dir.path())
            .env("XDG_CACHE_HOME", law.path("cache"))
            .output()
            .unwrap();
        assert_eq!(
            output.status.code(),
            Some(expected),
            "{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        report["tests"].as_array().unwrap().clone()
    };
    let bad = "local/app@1/main/bad";
    let input = |name| {
        hirsel_native_fixtures::workspace()
            .join(std::env::var_os(name).unwrap())
            .canonicalize()
            .unwrap()
    };
    let driver = input("HIRSEL_DEV_TEST_DRIVER");
    let bin = law.path("bin");
    std::fs::create_dir(&bin).unwrap();
    std::os::unix::fs::symlink(&driver, bin.join("hirsel")).unwrap();
    let run = |package, runtime, extra: &[&str]| {
        let mut command = Command::new(&driver);
        command
            .args([
                "test",
                package,
                "--json",
                "--test-timeout",
                "300",
                "--libraries",
            ])
            .arg(&law.libraries)
            .arg("--store")
            .arg(law.path("compiler-store"))
            .arg("--runtime")
            .arg(input(runtime))
            .args(extra);
        command
    };
    let ordinary = rows(run("app", "HIRSEL_CORE_RT_ARCHIVE", &[]), 0);
    assert_eq!(ordinary.len(), 2, "{ordinary:?}");
    assert!(
        ordinary.iter().all(|row| row["passed"] == true),
        "{ordinary:?}"
    );
    let sweep = rows(
        run(
            "app",
            "HIRSEL_CORE_RT_OBSERVED_ARCHIVE",
            &["--fail-each", "io", "--backend", "cranelift,llvm"],
        ),
        1,
    );
    let path = std::env::join_paths(
        std::iter::once(bin).chain(std::env::split_paths(&std::env::var_os("PATH").unwrap())),
    )
    .unwrap();
    for engine in ["cranelift", "llvm"] {
        let row = |definition| {
            sweep
                .iter()
                .find(|row| row["engine"] == engine && row["definition"] == definition)
                .unwrap()
        };
        let failed = row(bad);
        assert_eq!(failed["failure"]["io"], 2, "{failed}");
        assert_eq!(failed["failure"]["kind"], "Fail", "{failed}");
        assert_eq!(
            failed["failure"]["detail"], "second directory creation was refused",
            "{failed}"
        );
        let good = row("local/app@1/main/good");
        assert_eq!(good["passed"], true, "{good}");
        assert_eq!(good["source"], "executed", "{good}");
        let repro = failed["repro"].as_str().unwrap();
        let mut command = Command::new("sh");
        command.args(["-c", &format!("{repro} --json")]);
        command.env("PATH", &path);
        let again = rows(command, 1);
        assert_eq!(again.len(), 1, "{again:?}");
        assert_eq!(again[0]["definition"], bad);
        assert_eq!(again[0]["failure"], failed["failure"]);
    }

    let external = law.path("external");
    std::fs::create_dir(&external).unwrap();
    law.manifest(
        "drift",
        "local/drift",
        "1.0.0",
        &format!(
            "sources: [(\"main.hirsel\", \"main\")], dependencies: [], tests: Some(Tests(sources: [], root_limit: Some(1048576), grants: [Dir(\"{}\")], runs: [])),",
            external.display(),
        ),
    );
    law.write(
        "drift/main.hirsel",
        r#"
@test
fn changes(d: Dir) -> Result[(), ()] waits {
    match host.mkdir(d, "sticky") {
        Ok(()) => result.unwrap(host.mkdir(d, "baseline")),
        Error(Other(_)) => return Ok(()),
        Error(Exists) => {
            if let Ok(()) = host.mkdir(d, "changed") {
                fail("the drifted operation changed the host")
            }
        },
        Error(_) => fail("unexpected I/O error"),
    }
    Ok(())
}
"#,
    );
    let drift = rows(
        run(
            "drift",
            "HIRSEL_CORE_RT_OBSERVED_ARCHIVE",
            &["--fail-each", "io", "--backend", "cranelift"],
        ),
        1,
    );
    assert_eq!(drift.len(), 1, "{drift:?}");
    assert_eq!(drift[0]["failure"]["io"], 2, "{drift:?}");
    assert_eq!(drift[0]["failure"]["kind"], "io", "{drift:?}");
    assert_eq!(
        drift[0]["failure"]["detail"], "the io sequence changed before the injected refusal",
        "{drift:?}"
    );
    assert!(external.join("sticky").is_dir());
    assert!(external.join("baseline").is_dir());
    assert!(!external.join("changed").exists());
}
