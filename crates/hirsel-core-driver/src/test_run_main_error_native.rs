/// Bug: `hirsel run` of a `main` that returns `Error(e)` exited 1 with no
/// output, and then with only the driver's outcome line, so the value that
/// said what went wrong was lost. PROG-3: the run writes `error: ` and `e` as
/// Hirsel source, a `Secret` as `[secret]`, on both engines' entry glue.
#[test]
fn run_writes_main_error_value_then_names_the_outcome() {
    let law = PackageLaw::new();
    law.manifest(
        "app",
        "local/app",
        "1.0.0",
        "sources: [(\"main.hirsel\", \"main\")], dependencies: [],",
    );
    let types = "type ServeError = Configuration | Bind(port: u16)\n\
        type AppError = Serve(ServeError) | Config(file: String, key: Secret)\n";
    let cases = [
        (
            r#"pub fn main() -> Result[(), AppError] {
    let b = string.into_bytes(string.from("pencil"))
    let key = result.unwrap(secret.seal(take b, string.from("tls_send(beta.test)")))
    Error(Config(file: "a\tb.conf", key: key))
}
"#,
            r#"error: Config(file: "a\tb.conf", key: [secret])"#,
        ),
        (
            "pub fn main() -> Result[(), AppError] { Error(Serve(Configuration)) }\n",
            "error: Serve(Configuration)",
        ),
    ];
    for (main, line) in cases {
        law.write("app/main.hirsel", &format!("{types}{main}"));
        for engine in ["cranelift", "llvm"] {
            let (status, stdout, stderr) = law.run(&["run", "app", "--backend", engine]);
            assert_eq!(status, Some(1), "{engine}: {stdout}\n{stderr}");
            let stderr: Vec<_> = stderr
                .lines()
                .filter(|line| !line.starts_with("hirsel: created hirsel.lock"))
                .collect();
            assert_eq!(
                stderr,
                [line, "hirsel: main returned an error, exit status 1"],
                "{engine}"
            );
        }
    }
}

include!("test_run_simulation_native.rs");

fn test_pass_cache_cli() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let app = dir.path().join("test-app");
    std::fs::create_dir(&app).unwrap();
    std::fs::write(
        app.join("main.hirsel"),
        r#"
@test
fn good() -> Result[(), ()] waits { Ok(()) }
@test
fn rejected() -> Result[(), ()] { Error(()) }
"#,
    )
    .unwrap();
    let runtime = root.join(std::env::var_os("HIRSEL_CORE_RT_ARCHIVE").unwrap());
    let llvm = PathBuf::from(std::env::var_os("LLVM_SYS_231_PREFIX").unwrap());
    let base = [
        "test".into(),
        app.display().to_string(),
        "--set".into(),
        "tests.root_limit=1048576".into(),
        "--runtime".into(),
        runtime.display().to_string(),
        "--cc".into(),
        llvm.join("bin/clang").display().to_string(),
        "--libraries".into(),
        root.join("core").display().to_string(),
        "--source-core".into(),
        "--store".into(),
        dir.path().join("store").display().to_string(),
    ];
    let run = |args: &[&str], code| {
        let mut invocation = base.to_vec();
        invocation.extend(args.iter().map(|s| (*s).to_owned()));
        let output = hirsel_native_fixtures::process::tape_request_command(&invocation, dir.path())
            .env("XDG_CACHE_HOME", dir.path().join("cache"))
            .env_remove("LD_LIBRARY_PATH")
            .env("HIRSEL_HOST_PID", "invalid")
            .env("HIRSEL_CONTROL_FD", "4")
            .env("HIRSEL_SCRATCH", dir.path().join("absent-scratch"))
            .output()
            .unwrap();
        let out = String::from_utf8(output.stdout).unwrap();
        assert_eq!(
            output.status.code(),
            Some(code),
            "{out}\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let out = out
            .split_once(hirsel_native_fixtures::process::CHILD_MARK)
            .unwrap()
            .1;
        if args.contains(&"--json") {
            return out.to_owned();
        }
        out.lines()
            .map(|line| {
                if line.starts_with("pass executed ") || line.starts_with("fail executed ") {
                    let (row, time) = line.rsplit_once(" (").unwrap();
                    assert!(time.strip_suffix(" ms)").unwrap().parse::<f64>().unwrap() >= 0.0);
                    row
                } else {
                    line
                }
            })
            .flat_map(|line| [line, "\n"])
            .collect::<String>()
    };

    // The repro keeps every setting but selection, scheduling and report format.
    let repro = |extra: &str| {
        format!(
            "hirsel {} --exact local/app@1/main/rejected {}{extra}",
            base[..2].join(" "),
            base[2..].join(" ")
        )
    };
    let report = |good: &str, counts: &str, extra: &str| {
        let repro = repro(extra);
        format!(
            "{good}\n\
             fail executed local/app@1/main/rejected: returned an error, exit status 1: error: ()\n  \
             repro: {repro}\n\
             test result: {counts}\n  \
             failure group local/app@1/main/rejected (cranelift): error: () (1 run)\n  \
             {repro}\n"
        )
    };
    let executed = "pass executed local/app@1/main/good";
    let cached = "pass cached local/app@1/main/good";
    assert_eq!(
        run(&["-j", "1"], 1),
        report(
            executed,
            "1 passed, 1 failed, 0 timed out, 0 cached, 0 not run",
            ""
        )
    );
    assert_eq!(
        run(&["-j", "2"], 1),
        report(
            cached,
            "0 passed, 1 failed, 0 timed out, 1 cached, 0 not run",
            ""
        )
    );
    assert_eq!(
        run(&["--rerun"], 1),
        report(
            executed,
            "1 passed, 1 failed, 0 timed out, 0 cached, 0 not run",
            " --rerun"
        )
    );
    let mut rows =
        serde_json::from_str::<serde_json::Value>(&run(&["--json"], 1)).unwrap()["result"].take();
    let executed_time = rows["tests"][1]
        .as_object_mut()
        .unwrap()
        .remove("wall_ms")
        .unwrap();
    assert!(executed_time.as_f64().unwrap() >= 0.0);
    // The cached pass reports its recorded execution's time, apart from
    // `wall_ms`, which it leaves empty.
    let recorded_time = rows["tests"][0]
        .as_object_mut()
        .unwrap()
        .remove("original_wall_ms")
        .unwrap();
    assert!(recorded_time.is_u64(), "{recorded_time}");
    assert_eq!(
        rows,
        serde_json::json!({
            "passed": false,
            "summary": {"passed": 0, "failed": 1, "timed_out": 0, "cached": 1, "not_run": 0},
            "tests": [
                {"definition":"local/app@1/main/good","engine":"cranelift","passed":true,"source":"cached","status":0,"stdout":"","timed_out":false,"wall_ms":null},
                {"definition":"local/app@1/main/rejected","engine":"cranelift","passed":false,"source":"executed","status":1,"stdout":"","timed_out":false,"original_wall_ms":null,
                 "failure":{"kind":"error","site":null,"detail":"()"},"repro":repro("")}
            ]
        })
    );

    let good = ["--filter", "/good"];
    let cached_good = concat!(
        "pass cached local/app@1/main/good\n",
        "test result: 0 passed, 0 failed, 0 timed out, 1 cached, 0 not run\n",
    );
    assert_eq!(run(&good, 0), cached_good);
    // A filter that matches no test is refused (status 2) before any summary.
    assert_eq!(run(&["--filter", "/absent"], 2), "");
    let with_grant = ["--filter", "/good", "--grant", "Stdout"];
    assert_eq!(run(&with_grant, 0), cached_good);
    let missing = dir.path().join("absent-dir");
    let with_dir = ["--filter", "/good", "--dir", missing.to_str().unwrap()];
    assert_eq!(run(&with_dir, 0), cached_good);
    let mut rerun_with_dir = with_dir.to_vec();
    rerun_with_dir.push("--rerun");
    assert_eq!(
        run(&rerun_with_dir, 0),
        concat!(
            "pass executed local/app@1/main/good\n",
            "test result: 1 passed, 0 failed, 0 timed out, 0 cached, 0 not run\n",
        )
    );
    assert_eq!(run(&with_dir, 0), cached_good);
    assert!(!missing.exists());
}
