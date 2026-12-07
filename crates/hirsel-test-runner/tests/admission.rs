use hirsel_native_fixtures::PackageLaw;
use std::process::Command;

hirsel_guard::install!();

/// An uncaught injected Capacity and a handled refusal both pass. A refusal
/// that the test turns into a different failure stops at that admission.
#[test]
fn test_cli_fail_each_admission_reproduces_mishandled_refusal() {
    let law = PackageLaw::new();
    law.manifest(
        "app",
        "local/app",
        "1.0.0",
        "sources: [(\"main.hirsel\", \"main\")], dependencies: [], tests: Some(Tests(sources: [], root_limit: Some(1048576), grants: [], runs: [])),",
    );
    law.write(
        "app/main.hirsel",
        r#"
@test
fn good() -> Result[(), ()] {
    let mut first: List[u64] = list.new()
    list.reserve(mut first, 11)
    let mut second: List[u64] = list.new()
    if let Error(_) = list.try_reserve(mut second, 23) {
        assert(list.len(second) == 0)
    }
    Ok(())
}
@test
fn bad() -> Result[(), ()] {
    let mut first: List[u64] = list.new()
    list.reserve(mut first, 11)
    let mut second: List[u64] = list.new()
    if let Error(_) = list.try_reserve(mut second, 23) {
        fail("second reserve was refused")
    }
    let mut third: List[u64] = list.new()
    if let Error(_) = list.try_reserve(mut third, 35) {
        fail("third reserve was refused")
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
        let report =
            serde_json::from_slice::<serde_json::Value>(&output.stdout).unwrap()["result"].take();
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
    let run = |runtime, extra: &[&str]| {
        let mut command = Command::new(&driver);
        command
            .args([
                "test",
                "app",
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
    let ordinary = rows(run("HIRSEL_CORE_RT_ARCHIVE", &[]), 0);
    assert!(
        ordinary.iter().all(|row| row["passed"] == true),
        "{ordinary:?}"
    );
    let sweep = rows(
        run(
            "HIRSEL_CORE_RT_OBSERVED_ARCHIVE",
            &[
                "--fail-each",
                "admission",
                "--backend",
                "cranelift,llvm",
                "-j",
                "2",
            ],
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
        assert_eq!(failed["failure"]["admission"], 2, "{failed}");
        assert_eq!(failed["failure"]["kind"], "Fail", "{failed}");
        assert_eq!(
            failed["failure"]["detail"], "second reserve was refused",
            "{failed}"
        );
        let good = row("local/app@1/main/good");
        assert_eq!(good["passed"], true, "{good}");
        assert_eq!(good["source"], "executed", "{good}");
        let repro = failed["repro"].as_str().unwrap();
        let mut command = Command::new("sh");
        command.args(["-c", &format!("{repro} --json -j 1")]);
        command.env("PATH", &path);
        let again = rows(command, 1);
        assert_eq!(again.len(), 1, "{again:?}");
        assert_eq!(again[0]["definition"], bad);
        assert_eq!(again[0]["failure"], failed["failure"]);
    }
}
