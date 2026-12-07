use hirsel_native_fixtures::PackageLaw;
use std::path::PathBuf;
use std::process::Command;

hirsel_guard::install!();

/// A refused write returns EIO and leaves the newly opened file empty.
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
fn write_payload(d: Dir) -> bool waits {
    let mut file = match host.open(d, "payload", CreateNew) {
        Ok(take opened) => take opened,
        Error(Other(5)) => return false,
        Error(_) => fail("unexpected open error"),
    }
    let refused = match host.write(mut file, b"hello") {
        Ok(()) => false,
        Error(WriteError(written: 0, error: Other(5))) => true,
        Error(_) => fail("unexpected write error"),
    }
    match host.stat_file(mut file) {
        Ok(info) => {
            if refused {
                assert(info.size == 0)
            } else {
                assert(info.size == 5)
            }
        },
        Error(Other(5)) => assert(!refused),
        Error(_) => fail("unexpected stat error"),
    }
    result.unwrap(host.close(take file))
    refused
}
@test
fn good(d: Dir) -> Result[(), ()] waits {
    let _ = write_payload(d)
    Ok(())
}
@test
fn bad(d: Dir) -> Result[(), ()] waits {
    if write_payload(d) {
        fail("the write was refused and committed zero bytes")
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
            &[
                "--fail-each",
                "io",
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
        assert_eq!(failed["failure"]["io"], 2, "{failed}");
        assert_eq!(failed["failure"]["kind"], "Fail", "{failed}");
        assert_eq!(
            failed["failure"]["detail"], "the write was refused and committed zero bytes",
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
            &["--fail-each", "io", "--backend", "cranelift", "-j", "2"],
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

fn input(name: &str) -> PathBuf {
    hirsel_native_fixtures::workspace()
        .join(std::env::var_os(name).unwrap())
        .canonicalize()
        .unwrap()
}

#[test]
fn local_test_report_groups_structured_causes_with_a_sample_repro() {
    let law = PackageLaw::new();
    law.manifest(
        "app",
        "local/app",
        "1.0.0",
        "sources: [(\"main.hirsel\", \"main\")], dependencies: [], tests: Some(Tests(sources: [], root_limit: Some(1048576), grants: [], runs: [])),",
    );
    law.write(
        "app/main.hirsel",
        r#"fn shared() -> Result[(), ()] {
    fail("shared cause")
}
@test
fn first() -> Result[(), ()] { shared() }
@test
fn second() -> Result[(), ()] { shared() }
"#,
    );
    let run = |extra: &[&str]| {
        let output = Command::new(input("HIRSEL_DEV_TEST_DRIVER"))
            .current_dir(law.dir.path())
            .env("XDG_CACHE_HOME", law.path("cache"))
            .args([
                "test",
                "app",
                "--sim",
                "--seeds",
                "3",
                "--seed-base",
                "10",
                "--backend",
                "cranelift,llvm",
                "--test-timeout",
                "300",
                "--libraries",
            ])
            .arg(&law.libraries)
            .arg("--store")
            .arg(law.path("compiler-store"))
            .arg("--runtime")
            .arg(input("HIRSEL_CORE_RT_ARCHIVE"))
            .args(extra)
            .output()
            .unwrap();
        let stdout = String::from_utf8(output.stdout).unwrap();
        assert_eq!(
            output.status.code(),
            Some(1),
            "{stdout}\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
        stdout
    };
    let report =
        serde_json::from_str::<serde_json::Value>(&run(&["--json"])).unwrap()["result"].take();
    let rows = report["tests"].as_array().unwrap();
    let site = rows[0]["failure"]["site"].as_str().unwrap();
    assert!(site.contains("main.hirsel:2:"), "{site}");
    let terminal = run(&[]);
    let (runs, summary) = terminal.split_once("test result: ").unwrap();
    for engine in ["cranelift", "llvm"] {
        for definition in ["local/app@1/main/first", "local/app@1/main/second"] {
            for seed in 10..=12 {
                let row = rows
                    .iter()
                    .find(|row| {
                        row["engine"] == engine
                            && row["definition"] == definition
                            && row["seed"] == seed
                    })
                    .unwrap();
                assert_eq!(row["failure"]["kind"], "Fail", "{row}");
                assert_eq!(row["failure"]["site"], site, "{row}");
                assert_eq!(row["failure"]["detail"], "shared cause", "{row}");
                assert!(
                    runs.contains(&format!(
                        "fail executed {definition} (seed {seed}, {engine})"
                    )),
                    "{terminal}"
                );
            }
            assert!(
                summary.contains(&format!(
                    "{definition} ({engine}): Fail at {site} (3 runs, sample seed 10)"
                )),
                "{summary}"
            );
            assert!(
                summary.contains(&format!(
                    "--exact {definition} --seed 10 --backend {engine}"
                )),
                "{summary}"
            );
        }
    }
    assert_eq!(report["summary"]["failed"], 12);
    for seed in [11, 12] {
        assert!(!summary.contains(&format!("--seed {seed} ")), "{summary}");
    }
}
