#[test]
fn simulation_runs_fresh_seeds_and_reproduces_one_failure() {
    let law = PackageLaw::new();
    law.manifest("app", "local/app", "1.0.0",
        "sources: [(\"main.hirsel\", \"main\")], dependencies: [(\"std\", Toolchain(package: \"std\", major: 1, authority: []))], tests: Some(Tests(sources: [], root_limit: Some(1048576), grants: [Env([\"HIRSEL_TEST_SIM_SEED\"])], runs: [])),",
    );
    law.write(
        "app/main.hirsel",
        r#"
@test
fn seeded(e: Env) -> Result[(), ()] {
    match std.sim.world.test_seed(e) {
        Some(0) => Ok(()),
        Some(1) => Error(()),
        None => fail("absent simulation seed"),
        Some(2) => Ok(()),
        _ => fail("unexpected simulation seed")
    }
}
"#,
    );
    let shared = law.path("shared-passes");
    let result = |checkout: &PackageLaw, args: &[&str], expected| {
        let mut arguments = args.to_vec();
        arguments.extend(["--test-cache", shared.to_str().unwrap()]);
        let (status, stdout, stderr) = checkout.run_with_closed_loader(&arguments);
        assert_eq!(status, Some(expected), "{stdout}\n{stderr}");
        serde_json::from_str::<serde_json::Value>(&stdout).unwrap()
    };
    let sweep = result(&law, &["test", "app", "--sim", "--seeds", "3", "--json"], 1);
    let runs = sweep["tests"].as_array().unwrap();
    assert_eq!(runs.len(), 3);
    for (row, (seed, passed)) in runs.iter().zip([(0u64, true), (1, false), (2, true)]) {
        assert_eq!(row["seed"], seed);
        assert_eq!(row["source"], "executed");
        assert_eq!(row["passed"], passed);
        assert_eq!(row["status"], if passed { 0 } else { 1 });
    }
    let other = PackageLaw::new();
    for file in ["app/hirsel.hcfg", "app/main.hirsel"] {
        other.write(file, std::fs::read(law.path(file)).unwrap());
    }
    let warm = result(
        &other,
        &[
            "test",
            "app",
            "--sim",
            "--seeds",
            "2",
            "--seed-base",
            "1",
            "--json",
        ],
        1,
    );
    let rows = warm["tests"].as_array().unwrap();
    assert_eq!(rows[0]["seed"], 1);
    assert_eq!(rows[0]["source"], "executed");
    assert_eq!(rows[0]["passed"], false);
    assert_eq!(rows[1]["seed"], 2);
    assert_eq!(rows[1]["source"], "cached", "{warm}");
    assert_eq!(rows[1]["passed"], true);
    let unseeded = result(&other, &["test", "app", "--json"], 1);
    let row = &unseeded["tests"][0];
    assert!(row["seed"].is_null());
    assert_eq!(row["source"], "executed");
    assert_eq!(row["status"], 101);
    assert!(
        row["stderr"]
            .as_str()
            .unwrap()
            .contains("absent simulation seed"),
        "{row}"
    );
    let deadline = result(
        &other,
        &[
            "test",
            "app",
            "--seed",
            "2",
            "--test-timeout",
            "300",
            "--json",
        ],
        0,
    );
    let row = &deadline["tests"][0];
    assert_eq!(row["source"], "executed");
    assert_eq!(row["passed"], true);
    let (status, stdout, stderr) = law.run(&["test", "app", "--seed", "1"]);
    assert_eq!(status, Some(1), "{stdout}\n{stderr}");
    assert!(
        stdout.contains(
            "fail executed local/app@1/main/seeded (seed 1): returned an error, exit status 1"
        ),
        "{stdout}"
    );
    assert_eq!(stdout.lines().count(), 3, "{stdout}");
}

#[test]
#[ignore = "explicit native integration target"]
fn prog4_independent_runs_limits_and_outcomes_cranelift() {
    if reexec_with_closed_loader(
        "native::tests::prog4_independent_runs_limits_and_outcomes_cranelift",
    ) {
        return;
    }
    prog4_runs(Backend::Cranelift);
    prog4_pass_cache(Backend::Cranelift);
    coverage_off_and_known_arms(Backend::Cranelift, false);
}
#[test]
#[ignore = "explicit native integration target"]
fn prog4_independent_runs_limits_and_outcomes_llvm() {
    if reexec_with_closed_loader("native::tests::prog4_independent_runs_limits_and_outcomes_llvm") {
        return;
    }
    prog4_runs(Backend::Llvm);
    prog4_pass_cache(Backend::Llvm);
    // Engines agree: every site of the program, for one input, is reached or
    // not alike under Cranelift and both LLVM builds.
    let cranelift = coverage_off_and_known_arms(Backend::Cranelift, false);
    assert_eq!(coverage_off_and_known_arms(Backend::Llvm, false), cranelift);
    assert_eq!(coverage_off_and_known_arms(Backend::Llvm, true), cranelift);
    reordered_blocks_refused();
    release_engines_agree();
}

fn reexec_with_closed_loader(test: &str) -> bool {
    if std::env::var_os("LD_LIBRARY_PATH").is_none() {
        return false;
    }
    let child = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--ignored", "--exact", test])
        .env_remove("LD_LIBRARY_PATH")
        .output()
        .unwrap();
    assert!(
        child.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&child.stdout),
        String::from_utf8_lossy(&child.stderr)
    );
    true
}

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

    let executed = concat!(
        "pass executed local/app@1/main/good\n",
        "fail executed local/app@1/main/rejected: returned an error, exit status 1: error: ()\n",
        "test result: 1 passed, 1 failed, 0 timed out, 0 cached\n",
        "  --exact local/app@1/main/rejected\n",
    );
    let cached = concat!(
        "pass cached local/app@1/main/good\n",
        "fail executed local/app@1/main/rejected: returned an error, exit status 1: error: ()\n",
        "test result: 0 passed, 1 failed, 0 timed out, 1 cached\n",
        "  --exact local/app@1/main/rejected\n",
    );
    assert_eq!(run(&["-j", "1"], 1), executed);
    assert_eq!(run(&["-j", "2"], 1), cached);
    assert_eq!(run(&["--rerun"], 1), executed);
    let mut rows: serde_json::Value = serde_json::from_str(&run(&["--json"], 1)).unwrap();
    let executed_time = rows["tests"][1]
        .as_object_mut()
        .unwrap()
        .remove("wall_ms")
        .unwrap();
    assert!(executed_time.as_f64().unwrap() >= 0.0);
    assert_eq!(
        rows,
        serde_json::json!({
            "passed": false,
            "summary": {"passed": 0, "failed": 1, "timed_out": 0, "cached": 1},
            "tests": [
                {"definition":"local/app@1/main/good","passed":true,"source":"cached","status":0,"stdout":"","stderr":"","timed_out":false,"wall_ms":null},
                {"definition":"local/app@1/main/rejected","passed":false,"source":"executed","status":1,"stdout":"","stderr":"error: ()\n","timed_out":false}
            ]
        })
    );

    let good = ["--filter", "/good"];
    let cached_good = concat!(
        "pass cached local/app@1/main/good\n",
        "test result: 0 passed, 0 failed, 0 timed out, 1 cached\n",
    );
    assert_eq!(run(&good, 0), cached_good);
    assert_eq!(
        run(&["--filter", "/absent"], 2),
        "test result: 0 passed, 0 failed, 0 timed out, 0 cached\n"
    );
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
            "test result: 1 passed, 0 failed, 0 timed out, 0 cached\n",
        )
    );
    assert_eq!(run(&with_dir, 0), cached_good);
    assert!(!missing.exists());
}

#[test]
fn test_cli_final_summary_counts_run_rows() {
    let law = PackageLaw::new();
    law.manifest(
        "app",
        "local/app",
        "1.0.0",
        r#"sources: [("main.hirsel", "main")], dependencies: [],
tests: Some(Tests(sources: [], root_limit: Some(1048576), grants: [Clock], runs: [])),"#,
    );
    law.write(
        "app/main.hirsel",
        r#"
@test
fn good() -> Result[(), ()] { Ok(()) }
@test
fn rejected() -> Result[(), ()] { Error(()) }
@test
fn slow(c: Clock) -> Result[(), ()] waits {
    host.sleep_until(c, host.mono_ns(c) + 60000000000u64)
    Ok(())
}
"#,
    );
    let run = |cache: &str, options: &[&str], expected| {
        let cache = law.path(cache);
        let mut args = vec![
            "test",
            "app",
            "-j",
            "2",
            "--test-cache",
            cache.to_str().unwrap(),
            "--test-timeout",
            "1",
        ];
        args.extend(options);
        let (status, stdout, stderr) = law.run_with_closed_loader(&args);
        assert_eq!(status, Some(expected), "{stdout}\n{stderr}");
        stdout
    };

    // Only good at seed 8 is warm. The sweep executes good at seed 9,
    // and both seeds reject and time out once each.
    let sweep = |cache, format: &[&str]| {
        run(
            cache,
            &["--seed", "8", "--exact", "local/app@1/main/good"],
            0,
        );
        let mut args = vec!["--sim", "--seeds", "2", "--seed-base", "8"];
        args.extend(format);
        run(cache, &args, 1)
    };
    let stdout = sweep("terminal-passes", &[]);
    assert_eq!(
        stdout.split_once("test result: ").map(|(_, tail)| tail),
        Some(concat!(
            "1 passed, 2 failed, 2 timed out, 1 cached\n",
            "  --exact local/app@1/main/rejected --seed 8\n",
            "  --exact local/app@1/main/slow --seed 8\n",
            "  --exact local/app@1/main/rejected --seed 9\n",
            "  --exact local/app@1/main/slow --seed 9\n",
        )),
        "{stdout}"
    );

    let stdout = sweep("json-passes", &["--json"]);
    let report: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(
        report["summary"],
        serde_json::json!({"passed": 1, "failed": 2, "timed_out": 2, "cached": 1})
    );

    let stdout = run(
        "terminal-passes",
        &["--exact", "local/app@1/main/rejected"],
        1,
    );
    assert_eq!(
        stdout.split_once("test result: ").map(|(_, tail)| tail),
        Some(concat!(
            "0 passed, 1 failed, 0 timed out, 0 cached\n",
            "  --exact local/app@1/main/rejected\n",
        )),
        "{stdout}"
    );
}

#[test]
fn closed_test_scheduler_visits_both_mailbox_orders() {
    let law = PackageLaw::new();
    let options = native_options(Backend::Cranelift, law.dir.path());
    let kit = PathBuf::from(std::env::var_os("HIRSEL_LINK_KIT").unwrap());
    let driver =
        hirsel_native_fixtures::install_test_driver(law.dir.path(), &options.runtime, &kit);
    law.manifest(
        "app",
        "local/app",
        "1.0.0",
        r#"sources: [("main.hirsel", "main")],
dependencies: [("std", Toolchain(package: "std", major: 1, authority: []))],
tests: Some(Tests(sources: [], root_limit: Some(67108864), grants: [Tasks, Env(["HIRSEL_TEST_SIM_SEED"])], runs: [])),"#,
    );
    law.write(
        "app/main.hirsel",
        r#"fn send_value(take input: (Sender[u64], u64)) waits {
    let (take tx, n) = take input
    result.unwrap(channel.send(tx, n))
}

@test
fn choose(tasks: Tasks, env: Env) -> Result[(), u64] waits {
    let (tx, rx): (Sender[u64], Receiver[u64]) = channel.new(1)
    let left = task.spawn(tasks, bytes 4096, (channel.sender(tx), 10u64), send_value)
    let right = task.spawn(tasks, bytes 4096, (take tx, 20u64), send_value)
    let first = result.unwrap(channel.receive(rx))
    let second = result.unwrap(channel.receive(rx))
    result.unwrap(task.join(take left))
    result.unwrap(task.join(take right))
    let observed = 100 * first + second
    let expected = match std.sim.world.test_seed(env) {
        Some(0) => 2010u64,
        Some(4) => 1020u64,
        None => 1020u64,
        _ => fail("unexpected test seed")
    }
    if observed == expected { Ok(()) } else { Error(observed) }
}

@test
fn control() -> Result[(), ()] { Ok(()) }
"#,
    );
    let run = |seed: Option<&str>, jobs, force, live| {
        let mut args = vec!["test", "app", "--json", "--test-timeout", "300", "-j", jobs];
        if let Some(seed) = seed {
            args.extend(["--seed", seed]);
        }
        if force {
            args.push("--rerun");
        }
        let mut cmd = std::process::Command::new(&driver);
        cmd.args(law.request_args(&args, "packages"))
            .current_dir(law.dir.path())
            .env("XDG_CACHE_HOME", law.path("cache"));
        cmd.env_remove("LD_LIBRARY_PATH");
        if live {
            cmd.env("HIRSEL_UNTIED", "2");
        } else {
            cmd.env_remove("HIRSEL_UNTIED");
        }
        let out = cmd.output().unwrap();
        assert!(
            out.status.success(),
            "{}\n{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        let result: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        result["tests"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["definition"] == "local/app@1/main/choose")
            .unwrap()
            .clone()
    };
    // The v1 stream gives rank one for seed zero and rank zero for seed four.
    // The guest checks both messages, including which sender wins the mailbox.
    for seed in [Some("0"), Some("4"), None] {
        let serial = run(seed, "1", false, false);
        assert_eq!(serial["source"], "executed", "{serial}");
        let concurrent = run(seed, "4", true, false);
        assert_eq!(concurrent["source"], "executed", "{concurrent}");
        assert_eq!(serial["stdout"], concurrent["stdout"]);
        let warm = run(seed, "4", false, false);
        assert_eq!(warm["source"], "cached", "{warm}");
        assert_eq!(warm["stdout"], serial["stdout"]);
    }
    for _ in 0..2 {
        let stress = run(Some("4"), "4", false, true);
        assert_eq!(stress["source"], "executed", "{stress}");
    }
}
