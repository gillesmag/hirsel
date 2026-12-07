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

/// Under `-j 2`, laws whose combined `hirsel.hcfg` `root_limit` budgets exceed
/// the process memory cap (`HIRSEL_MEMORY_LIMIT`) must not run concurrently,
/// while a law whose own budget meets or exceeds the cap still runs once alone.
#[test]
fn test_cli_j2_admits_laws_within_process_memory_cap() {
    let law = PackageLaw::new();
    law.manifest(
        "app",
        "local/app",
        "1.0.0",
        r#"sources: [("main.hirsel", "main")], dependencies: [], tests: Some(Tests(
    sources: [],
    root_limit: Some(335544320),
    grants: [Clock, Stdout],
    runs: [
        ("local/app@1/main/at_cap", TestRun(root_limit: Some(536870912))),
        ("local/app@1/main/over_cap", TestRun(root_limit: Some(671088640))),
    ],
)),"#,
    );
    law.write(
        "app/main.hirsel",
        r#"
fn write_hex(out: Stdout, v: u64) waits {
    let hex = string.as_bytes("0123456789abcdef")
    let mut buf: Bytes = list.with_capacity(16)
    let mut i: u64 = 0
    while i < 16 {
        let shift = (15 - i) * 4
        list.push(mut buf, hex[(v >> shift) & 15u64])
        i += 1
    }
    result.unwrap(stdout.write_bytes(out, buf))
}

fn timed(c: Clock, out: Stdout) -> Result[(), ()] waits {
    let start = host.wall_ms(c)
    host.sleep_until(c, host.mono_ns(c) + 300000000u64)
    let end = host.wall_ms(c)
    write_hex(out, start)
    result.unwrap(stdout.write(out, " "))
    write_hex(out, end)
    result.unwrap(stdout.write(out, "\n"))
    Ok(())
}

@test
fn first(c: Clock, out: Stdout) -> Result[(), ()] waits { timed(c, out) }

@test
fn second(c: Clock, out: Stdout) -> Result[(), ()] waits { timed(c, out) }

@test
fn at_cap(c: Clock, out: Stdout) -> Result[(), ()] waits { timed(c, out) }

@test
fn over_cap(c: Clock, out: Stdout) -> Result[(), ()] waits { timed(c, out) }
"#,
    );
    let input = |name| {
        hirsel_native_fixtures::workspace()
            .join(std::env::var_os(name).unwrap())
            .canonicalize()
            .unwrap()
    };
    let driver = input("HIRSEL_DEV_TEST_DRIVER");
    let output = Command::new(&driver)
        .args([
            "test",
            "app",
            "--json",
            "--rerun",
            "-j",
            "2",
            "--test-timeout",
            "300",
            "--libraries",
        ])
        .arg(&law.libraries)
        .arg("--store")
        .arg(law.path("compiler-store"))
        .arg("--runtime")
        .arg(input("HIRSEL_CORE_RT_ARCHIVE"))
        .current_dir(law.dir.path())
        .env("XDG_CACHE_HOME", law.path("cache"))
        .env("HIRSEL_MEMORY_LIMIT", "512M")
        .output()
        .unwrap();
    assert_eq!(
        output.status.code(),
        Some(0),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let report =
        serde_json::from_slice::<serde_json::Value>(&output.stdout).unwrap()["result"].take();
    let rows = report["tests"].as_array().unwrap();
    assert_eq!(rows.len(), 4, "{rows:?}");
    let mut spans = Vec::new();
    for row in rows {
        assert_eq!(row["passed"], true, "{row}");
        assert_eq!(row["source"], "executed", "{row}");
        let text = row["stdout"].as_str().unwrap().trim();
        let (start, end) = text
            .split_once(' ')
            .unwrap_or_else(|| panic!("expected two hex timestamps, got {text:?}"));
        let start = u64::from_str_radix(start, 16).unwrap();
        let end = u64::from_str_radix(end, 16).unwrap();
        assert!(end > start, "{row}");
        spans.push((row["definition"].as_str().unwrap().to_owned(), start, end));
    }
    for i in 0..spans.len() {
        for j in i + 1..spans.len() {
            let (ref a_name, a_start, a_end) = spans[i];
            let (ref b_name, b_start, b_end) = spans[j];
            assert!(
                a_end <= b_start || b_end <= a_start,
                "{a_name} [{a_start}, {a_end}] overlapped {b_name} [{b_start}, {b_end}] under 512M cap"
            );
        }
    }
}
