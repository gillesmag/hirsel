#[test]
fn simulation_runs_fresh_seeds_and_reproduces_one_failure() {
    let law = PackageLaw::new();
    let driver = hirsel_native_fixtures::ClosedTestDriver::install(&law);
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
        let (status, stdout, stderr) = driver.run(checkout, &arguments);
        assert_eq!(status, Some(expected), "{stdout}\n{stderr}");
        serde_json::from_str::<serde_json::Value>(&stdout).unwrap()["result"].take()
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
    assert_eq!(row["failure"]["kind"], "Fail", "{row}");
    assert_eq!(row["failure"]["detail"], "absent simulation seed", "{row}");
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
    // `test-fixed-inputs.v2` excludes `--test-timeout`: timed-out runs never
    // cache and the guest cannot observe the runner's watchdog.
    let row = &deadline["tests"][0];
    assert_eq!(row["source"], "cached");
    assert_eq!(row["passed"], true);
    let (status, stdout, stderr) = law.run(&["test", "app", "--seed", "1"]);
    assert_eq!(status, Some(1), "{stdout}\n{stderr}");
    assert!(
        stdout.contains(
            "fail executed local/app@1/main/seeded (seed 1): returned an error, exit status 1"
        ),
        "{stdout}"
    );
    let summary = stdout.split_once("test result: ").unwrap().1;
    let (counts, repro) = summary.split_once('\n').unwrap();
    assert_eq!(
        counts,
        "0 passed, 1 failed, 0 timed out, 0 cached, 0 not run"
    );
    assert_eq!(
        repro_selections(repro),
        [("local/app@1/main/seeded".to_owned(), Some(1))],
        "{stdout}"
    );
}

/// What each printed repro line selects: its `--exact` test and `--seed`.
fn repro_selections(lines: &str) -> Vec<(String, Option<u64>)> {
    lines
        .lines()
        .filter(|line| line.trim_start().starts_with("hirsel test "))
        .map(|line| {
            let words = shell_words(line.trim_start_matches("  repro: ").trim_start());
            assert_eq!(words[..3], ["hirsel", "test", "app"], "{line}");
            let after = |flag: &str| {
                let at = words.iter().position(|word| word == flag)?;
                Some(words[at + 1].clone())
            };
            (
                after("--exact").unwrap(),
                after("--seed").map(|seed| seed.parse().unwrap()),
            )
        })
        .collect()
}

/// A POSIX shell line's words: plain, single-quoted and backslash-escaped.
fn shell_words(line: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut word: Option<String> = None;
    let mut quoted = false;
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        match c {
            '\'' => {
                quoted = !quoted;
                word.get_or_insert_default();
            }
            '\\' if !quoted => word.get_or_insert_default().extend(chars.next()),
            ' ' if !quoted => words.extend(word.take()),
            c => word.get_or_insert_default().push(c),
        }
    }
    words.extend(word);
    words
}

#[test]
#[ignore = "explicit native integration target"]
fn prog4_independent_runs_limits_and_outcomes_cranelift() {
    if reexec_with_closed_loader(concat!(
        module_path!(),
        "::prog4_independent_runs_limits_and_outcomes_cranelift"
    )) {
        return;
    }
    prog4_runs(Backend::Cranelift);
    prog4_pass_cache(Backend::Cranelift);
    coverage_off_and_known_arms(Backend::Cranelift, false);
}
#[test]
#[ignore = "explicit native integration target"]
fn slab_program_runs_from_a_deep_store() {
    use hirsel_core_layout::ObjectFormat;
    use std::{fs, process::Command};

    match hirsel_core_driver::host::HOST_TARGET.object_format() {
        ObjectFormat::Elf => {}
        ObjectFormat::MachO => return,
    }
    let dir = tempfile::tempdir().unwrap();
    let mut options = native_options(Backend::Cranelift, dir.path());
    let segment = "store directory's $data\n".repeat(4);
    options.cas = dir.path().join(&segment).join(&segment).join(&segment);
    assert!(options.cas.as_os_str().len() > 256);
    options.output = dir.path().join("slab program");
    let source = r#"
pub fn main(arguments: Args) -> Result[(), Exit] {
    let Some(first) = args.get(arguments, 0) else { return Error(Exit(status: 8)) }
    let Some(second) = args.get(arguments, 1) else { return Error(Exit(status: 8)) }
    if args.len(arguments) == 2 && first == "arg with spaces" && second == "second" {
        Error(Exit(status: 7))
    } else {
        Error(Exit(status: 8))
    }
}
"#;
    let entry = DefPath::from_full("app@1/main/main").unwrap();
    let mut request = prog4_request(source, dir.path());
    request.entry = Some(entry.clone());
    let product = Driver::new(hirsel_compiler_id::IDENTITY)
        .check(request, &mut Meter::new(false))
        .unwrap();
    assert!(product.accepted(), "{:?}", product.diagnostics);
    let built = product.build(&entry, &options).unwrap();
    let script = fs::read(&built.executable).unwrap();
    assert!(script.iter().position(|&b| b == b'\n').unwrap() < 127);
    assert!(hirsel_mod::slab::image_start(&script).is_some());
    assert!(hirsel_launch::is_executable(
        &fs::File::open(&built.executable).unwrap()
    ));
    let run = Command::new(&built.executable)
        .current_dir(dir.path())
        .args(["arg with spaces", "second"])
        .output()
        .unwrap();
    assert_eq!(run.status.code(), Some(7), "{:?}", run.stderr);
    assert!(run.stdout.is_empty());
    assert!(run.stderr.is_empty());
}

#[test]
#[ignore = "explicit native integration target"]
fn prog4_independent_runs_limits_and_outcomes_llvm() {
    if reexec_with_closed_loader(concat!(
        module_path!(),
        "::prog4_independent_runs_limits_and_outcomes_llvm"
    )) {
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
    let (_, test) = test.split_once("::").unwrap();
    let mut child = std::process::Command::new(std::env::current_exe().unwrap());
    child.arg("--ignored").env_remove("LD_LIBRARY_PATH");
    hirsel_test_platform::process::run_exactly(child, test);
    true
}

/// A child run that names no test of this binary runs nothing, and the
/// parent must fail rather than read the empty run as a pass.
#[test]
#[should_panic]
fn a_run_naming_a_nonexistent_test_fails() {
    hirsel_test_platform::process::run_isolated("tests::no_test_has_this_name");
}

#[test]
fn test_cli_final_summary_counts_run_rows() {
    let law = PackageLaw::new();
    let driver = hirsel_native_fixtures::ClosedTestDriver::install(&law);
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
        let (status, stdout, stderr) = driver.run(&law, &args);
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
        stdout
            .split_once("test result: ")
            .and_then(|(_, tail)| tail.lines().next()),
        Some("1 passed, 2 failed, 2 timed out, 1 cached, 0 not run"),
        "{stdout}"
    );
    let failed = |test: &str, seed| (format!("local/app@1/main/{test}"), seed);
    assert_eq!(
        repro_selections(stdout.split_once("not run\n").unwrap().1),
        [failed("rejected", Some(8)), failed("slow", Some(8)),],
        "{stdout}"
    );

    let stdout = sweep("json-passes", &["--json"]);
    let report = serde_json::from_str::<serde_json::Value>(&stdout).unwrap()["result"].take();
    assert_eq!(
        report["summary"],
        serde_json::json!({"passed": 1, "failed": 2, "timed_out": 2, "cached": 1, "not_run": 0})
    );

    let stdout = run(
        "terminal-passes",
        &["--exact", "local/app@1/main/rejected"],
        1,
    );
    let (counts, repro) = stdout
        .split_once("test result: ")
        .and_then(|(_, tail)| tail.split_once('\n'))
        .unwrap();
    assert_eq!(
        counts,
        "0 passed, 1 failed, 0 timed out, 0 cached, 0 not run"
    );
    assert_eq!(
        repro_selections(repro),
        [failed("rejected", None)],
        "{stdout}"
    );
}

/// Law (cli.md, "Test failures"): a failure's printed repro line, run as a
/// command, selects that one test at its seed and fails the same way;
/// `--failed` runs exactly the instances that failed last; `--fail-fast` starts
/// nothing after the first failure; `--list` runs nothing.
#[test]
fn test_cli_repro_failed_fail_fast_and_list() {
    let law = PackageLaw::new();
    let driver = hirsel_native_fixtures::ClosedTestDriver::install(&law);
    law.manifest("app", "local/app", "1.0.0",
        "sources: [(\"main.hirsel\", \"main\")], dependencies: [(\"std\", Toolchain(package: \"std\", major: 1, authority: []))], tests: Some(Tests(sources: [], root_limit: Some(1048576), grants: [Clock, Env([\"HIRSEL_TEST_SIM_SEED\"])], runs: [])),",
    );
    law.write(
        "app/main.hirsel",
        r#"
@test
fn a_good() -> Result[(), ()] { Ok(()) }
@test
fn seeded(e: Env) -> Result[(), ()] {
    match std.sim.world.test_seed(e) {
        Some(1) => fail("seed one"),
        _ => Ok(())
    }
}
@test
fn z_slow(c: Clock) -> Result[(), ()] waits {
    host.sleep_until(c, host.mono_ns(c) + 60000000000u64)
    Ok(())
}
"#,
    );
    let cache = law.path("passes");
    let cache = cache.to_str().unwrap();
    let rows = |(status, stdout, stderr): (Option<i32>, String, String), expected| {
        assert_eq!(status, Some(expected), "{stdout}\n{stderr}");
        let report = serde_json::from_str::<serde_json::Value>(&stdout).unwrap()["result"].take();
        report["tests"].as_array().unwrap().clone()
    };
    let run = |args: &[&str], expected| {
        let mut args = args.to_vec();
        args.extend(["--test-cache", cache, "--test-timeout", "1", "--json"]);
        rows(driver.run(&law, &args), expected)
    };
    let seeded = "local/app@1/main/seeded";

    // Bug: the repro line drops the seed or a setting, or selects more than one test.
    let sweep = run(
        &["test", "app", "--sim", "--seeds", "3", "--exact", seeded],
        1,
    );
    let failed = &sweep[1];
    assert_eq!(failed["seed"], 1, "{failed}");
    assert_eq!(failed["failure"]["kind"], "Fail", "{failed}");
    assert_eq!(failed["failure"]["detail"], "seed one", "{failed}");
    let repro = shell_words(failed["repro"].as_str().unwrap());
    assert_eq!(repro[0], "hirsel");
    let mut argv = repro[1..].to_vec();
    argv.push("--json".to_owned());
    let again = rows(driver.run_exact(&law, &argv), 1);
    assert_eq!(again.len(), 1, "{again:?}");
    assert_eq!(again[0]["definition"], seeded);
    assert_eq!(again[0]["seed"], 1);
    assert_eq!(again[0]["failure"], failed["failure"]);

    // Bug: --failed loses the failing seed or reruns passing instances.
    let instance = |row: &serde_json::Value| (row["definition"].clone(), row["seed"].clone());
    let rerun = run(&["test", "app", "--failed"], 1);
    assert_eq!(
        rerun.iter().map(instance).collect::<Vec<_>>(),
        [(seeded.into(), 1.into())],
        "{rerun:?}"
    );

    // Bug: --fail-fast still starts a test after a failure. z_slow would time out.
    let fast = run(&["test", "app", "--seed", "1", "-j", "1", "--fail-fast"], 1);
    assert_eq!(fast[0]["passed"], true, "{fast:?}");
    assert_eq!(fast[1]["failure"]["detail"], "seed one", "{fast:?}");
    assert_eq!(
        fast[2],
        serde_json::json!({
            "definition": "local/app@1/main/z_slow",
            "engine": "cranelift",
            "passed": false,
            "not_run": true,
            "seed": 1
        })
    );

    // Bug: --list executes what it lists. A listed pass would be cached.
    let fresh = law.path("listed-passes");
    let fresh = fresh.to_str().unwrap();
    let list = |args: &[&str]| {
        let mut args = args.to_vec();
        args.extend(["--test-cache", fresh, "--json"]);
        let (status, stdout, stderr) = driver.run(&law, &args);
        assert_eq!(status, Some(0), "{stdout}\n{stderr}");
        serde_json::from_str::<serde_json::Value>(&stdout).unwrap()["result"].take()
    };
    let listed = list(&["test", "app", "--list", "--sim", "--seeds", "2"]);
    let test = |name: &str, seed: u64| {
        let definition = format!("local/app@1/main/{name}");
        serde_json::json!({"definition": definition, "seed": seed})
    };
    assert_eq!(
        listed["tests"],
        serde_json::json!([
            test("a_good", 0),
            test("seeded", 0),
            test("z_slow", 0),
            test("a_good", 1),
            test("seeded", 1),
            test("z_slow", 1),
        ])
    );
    let good = [
        "test",
        "app",
        "--exact",
        "local/app@1/main/a_good",
        "--seed",
        "0",
    ];
    assert_eq!(list(&good)["tests"][0]["source"], "executed");
    // Bug (G-97 V2): a hit takes its key's lock, so it waits behind a run of
    // the key and leaves a lock file for each pass it serves.
    let locks = std::path::Path::new(fresh).join("locks");
    std::fs::remove_dir_all(&locks).unwrap();
    assert_eq!(list(&good)["tests"][0]["source"], "cached");
    assert!(!locks.exists());
}

/// Law (cli.md, "Test failures"; PROG-4): a determined run whose result
/// contradicts the recorded pass under its key is `nondeterministic`, carries
/// both runs' outputs, and is reported once, not retried into a plain verdict.
#[test]
fn test_cli_reports_a_run_that_contradicts_its_recorded_pass_as_nondeterministic() {
    use std::os::unix::process::ExitStatusExt;
    let law = PackageLaw::new();
    let driver = hirsel_native_fixtures::ClosedTestDriver::install(&law);
    law.manifest("app", "local/app", "1.0.0",
        "sources: [(\"main.hirsel\", \"main\")], dependencies: [(\"std\", Toolchain(package: \"std\", major: 1, authority: []))], tests: Some(Tests(sources: [], root_limit: Some(1048576), grants: [], runs: [])),",
    );
    law.write(
        "app/main.hirsel",
        r#"
@test
fn flips() -> Result[(), ()] { fail("this run") }
"#,
    );
    let cache = law.path("passes");
    let run = |extra: &[&str], expected| {
        let mut args = vec![
            "test",
            "app",
            "--exact",
            "local/app@1/main/flips",
            "--test-cache",
            cache.to_str().unwrap(),
            "--json",
        ];
        args.extend(extra);
        let (status, stdout, stderr) = driver.run(&law, &args);
        assert_eq!(status, Some(expected), "{stdout}\n{stderr}");
        serde_json::from_str::<serde_json::Value>(&stdout).unwrap()["result"].take()
    };
    let store = super::TestCache::open(&cache).unwrap();
    let plan = run(&["--explain"], 0);
    let hex32 = |s: &str| ContentHash(hirsel_core_ids::hex::decode(s).unwrap().try_into().unwrap());
    let key = hex32(plan["tests"][0]["key"].as_str().unwrap());
    let snap = super::Snapshot::load(&store, hex32(plan["snapshot"].as_str().unwrap()))
        .unwrap()
        .unwrap();
    let claim = snap.only_claim(hirsel_compiler_id::IDENTITY);
    // An earlier run under the same key passed and printed `recorded`.
    let recorded = std::process::Output {
        status: std::process::ExitStatus::from_raw(0),
        stdout: b"recorded\n".to_vec(),
        stderr: Vec::new(),
    };
    let (laws, cov) = (super::LawReport::default(), RunCoverage::default());
    let exec = store.begin(key, claim.clone()).unwrap();
    exec.finish(
        &recorded,
        false,
        &laws,
        &cov,
        true,
        std::time::Duration::ZERO,
    )
    .unwrap();
    drop(exec);
    let (prior, ..) = store.get(key, &claim, false, false).unwrap();
    assert_eq!(prior.stdout, b"recorded\n");

    // Bug: a contradicted pass reads as a plain test failure, or loses the
    // recorded output that shows the two runs differ.
    let report = run(&["--rerun"], 1);
    let row = &report["tests"][0];
    assert_eq!(row["passed"], false, "{row}");
    assert_eq!(row["source"], "executed", "{row}");
    let failure = &row["failure"];
    assert_eq!(failure["kind"], "nondeterministic", "{row}");
    assert_eq!(
        failure["detail"], "differs from the recorded pass in status, stdout, stderr",
        "{row}"
    );
    assert_eq!(
        failure["recorded"],
        serde_json::json!({"status": 0, "stdout": "recorded\n", "stderr": ""}),
        "{row}"
    );
    assert_eq!(failure["run"]["status"], 101, "{row}");
    assert_eq!(failure["run"]["stdout"], "", "{row}");
    assert_eq!(failure["run"]["failure"]["kind"], "Fail", "{row}");
    assert_eq!(failure["run"]["failure"]["detail"], "this run", "{row}");
    assert_eq!(report["summary"]["failed"], 1, "{report}");
    assert!(store.disputed(key));
    assert!(store.get(key, &claim, false, false).is_none());

    // Bug: the verdict outlives the pass it contradicted. The key is now
    // disputed, so the next run has no recorded pass and fails plainly.
    let report = run(&[], 1);
    let row = &report["tests"][0];
    assert_eq!(row["source"], "executed", "{row}");
    assert_eq!(row["failure"]["kind"], "Fail", "{row}");
}

/// Law (cli.md, "Test selection and scheduling"): `-j N` changes how many
/// instances run at once, never a verdict, a failure or a repro line.
/// Bug: the seeds of one test, built at once into its one output directory,
/// run a half-written executable; or a unit's result is reported against
/// another unit's row.
#[test]
fn test_cli_verdicts_and_repro_lines_are_the_same_at_any_jobs() {
    let law = PackageLaw::new();
    let driver = hirsel_native_fixtures::ClosedTestDriver::install(&law);
    law.manifest("app", "local/app", "1.0.0",
        "sources: [(\"main.hirsel\", \"main\")], dependencies: [(\"std\", Toolchain(package: \"std\", major: 1, authority: []))], tests: Some(Tests(sources: [], root_limit: Some(1048576), grants: [Env([\"HIRSEL_TEST_SIM_SEED\"])], runs: [])),",
    );
    law.write(
        "app/main.hirsel",
        r#"
@test
fn a_good() -> Result[(), ()] { Ok(()) }
@test
fn one(e: Env) -> Result[(), ()] {
    match std.sim.world.test_seed(e) {
        Some(1) => fail("seed one"),
        _ => Ok(())
    }
}
@test
fn two(e: Env) -> Result[(), ()] {
    match std.sim.world.test_seed(e) {
        Some(2) => fail("seed two"),
        _ => Ok(())
    }
}
"#,
    );
    let cache = law.path("passes");
    let cache = cache.to_str().unwrap();
    let run = |jobs: &str| {
        let args = [
            "test",
            "app",
            "--sim",
            "--seeds",
            "4",
            "-j",
            jobs,
            "--rerun",
            "--test-cache",
            cache,
            "--json",
        ];
        let (status, stdout, stderr) = driver.run(&law, &args);
        assert_eq!(status, Some(1), "{stdout}\n{stderr}");
        let report = serde_json::from_str::<serde_json::Value>(&stdout).unwrap()["result"].take();
        report["tests"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| {
                let failure = (row["passed"] == false)
                    .then(|| (row["failure"]["detail"].clone(), row["repro"].clone()));
                (row["definition"].clone(), row["seed"].clone(), failure)
            })
            .collect::<Vec<_>>()
    };
    let serial = run("1");
    // The oracle: `one` fails at seed 1 alone, `two` at seed 2 alone.
    let failed = serial
        .iter()
        .filter(|(.., failure)| failure.is_some())
        .map(|(test, seed, failure)| (test.clone(), seed.clone(), failure.clone().unwrap().0))
        .collect::<Vec<_>>();
    assert_eq!(
        failed,
        [
            ("local/app@1/main/one".into(), 1.into(), "seed one".into()),
            ("local/app@1/main/two".into(), 2.into(), "seed two".into()),
        ],
        "{serial:?}"
    );
    assert_eq!(run("4"), serial);
}

/// Law (cli.md, "Test selection and scheduling"): `-j N` runs up to N
/// instances at once, counting each seed of one test as its own instance.
/// The oracle: instances run one at a time take, together, no less wall time
/// than the sum of their own runs, so a request that ends sooner than that sum
/// ran its seeds at once. Each seed sleeps for most of its run, so even a slow
/// build leaves the concurrent request well below the sum.
/// Bug: a request selecting one test decided it ran alone and launched its
/// seeds one at a time.
#[test]
fn test_cli_runs_the_seeds_of_one_test_at_once() {
    let law = PackageLaw::new();
    let driver = hirsel_native_fixtures::ClosedTestDriver::install(&law);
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
fn sleeps(c: Clock) -> Result[(), ()] waits {
    host.sleep_until(c, host.mono_ns(c) + 10000000000u64)
    Ok(())
}
"#,
    );
    let args = [
        "test",
        "app",
        "--sim",
        "--seeds",
        "3",
        "-j",
        "3",
        "--test-timeout",
        "120",
        "--json",
    ];
    let started = std::time::Instant::now();
    let (status, stdout, stderr) = driver.run(&law, &args);
    let elapsed = started.elapsed().as_secs_f64() * 1000.0;
    assert_eq!(status, Some(0), "{stdout}\n{stderr}");
    let report = serde_json::from_str::<serde_json::Value>(&stdout).unwrap()["result"].take();
    let runs = report["tests"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["wall_ms"].as_f64().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(runs.len(), 3, "{report}");
    let serial: f64 = runs.iter().sum();
    assert!(
        elapsed < serial,
        "the request took {elapsed} ms, no less than its runs one at a time ({serial} ms): {report}"
    );
}

/// Law (cli.md, "Test rounds and explanation"): `--explain` stores its snapshot under the
/// digest it prints, and `--since DIGEST` reports the one leaf whose module
/// changed, on the path from the test that reaches it, and no change for a
/// test that does not. The edit keeps every position, so the leaf's body
/// changes and its annex (each site's file, line and column) does not.
/// Bug: a closure's leaves read from the other snapshot's leaf table, which
/// reports leaves that did not change (or misses one that did).
#[test]
fn test_cli_explain_since_reports_the_changed_leaf() {
    let law = PackageLaw::new();
    let driver = hirsel_native_fixtures::ClosedTestDriver::install(&law);
    law.manifest(
        "app",
        "local/app",
        "1.0.0",
        r#"sources: [("main.hirsel", "main"), ("help.hirsel", "help")], dependencies: [],
tests: Some(Tests(sources: [], root_limit: Some(1048576), grants: [], runs: [])),"#,
    );
    law.write(
        "app/main.hirsel",
        r#"
fn other(x: u64) -> u64 { x - 1u64 }
@test
fn a_alone() -> Result[(), ()] { if other(2u64) == 1u64 { Ok(()) } else { Error(()) } }
@test
fn b_reaches() -> Result[(), ()] { if help.helper(1u64) == 1u64 { Ok(()) } else { Error(()) } }
"#,
    );
    let helper = |operator: &str| format!("pub fn helper(x: u64) -> u64 {{ x {operator} 1u64 }}\n");
    let cache = law.path("passes");
    let cache = cache.to_str().unwrap();
    let explain = |since: &[&str]| {
        let mut args = vec!["test", "app", "--explain", "--test-cache", cache, "--json"];
        args.extend(since);
        let (status, stdout, stderr) = driver.run(&law, &args);
        assert_eq!(status, Some(0), "{stdout}\n{stderr}");
        serde_json::from_str::<serde_json::Value>(&stdout).unwrap()["result"].take()
    };
    law.write("app/help.hirsel", &helper("*"));
    // The pass store an explanation stores into exists once a run made it.
    let (status, stdout, stderr) = driver.run(&law, &["test", "app", "--test-cache", cache]);
    assert_eq!(status, Some(0), "{stdout}\n{stderr}");
    let base = explain(&[]);
    let digest = base["snapshot"].as_str().unwrap();
    law.write("app/help.hirsel", &helper("+"));
    let since = explain(&["--since", digest]);
    let definition = |value: &serde_json::Value| {
        serde_json::from_value::<DefPath>(value["definition"].clone())
            .unwrap()
            .to_string()
    };
    let changes = since["tests"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| {
            let changes = row["changes"]
                .as_array()
                .unwrap()
                .iter()
                .map(|change| {
                    let reach = change["reach"].as_array().unwrap();
                    (
                        definition(&change["instance"]),
                        change["changed"].clone(),
                        reach.iter().map(definition).collect::<Vec<_>>(),
                    )
                })
                .collect::<Vec<_>>();
            (row["test"].as_str().unwrap().to_owned(), changes)
        })
        .collect::<Vec<_>>();
    let main = |name: &str| format!("local/app@1/main/{name}");
    let helper = "local/app@1/help/helper".to_owned();
    assert_eq!(
        changes,
        [
            (main("a_alone"), vec![]),
            (
                main("b_reaches"),
                vec![(
                    helper.clone(),
                    serde_json::json!(["body"]),
                    vec![main("b_reaches"), helper]
                )]
            ),
        ],
        "{since}"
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
            cmd.env("HIRSEL_TAPE_ORDER_ONLY", "1");
        } else {
            cmd.env_remove("HIRSEL_TAPE_ORDER_ONLY");
        }
        let out = cmd.output().unwrap();
        assert!(
            out.status.success(),
            "{}\n{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        let result =
            serde_json::from_slice::<serde_json::Value>(&out.stdout).unwrap()["result"].take();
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

/// Law (cli.md, "Test engines"): a test passes only when it passes on every
/// named engine. `wall_clock_reads_the_host` depends on its engine by
/// construction: the evaluator's model clock reads 1 first, a host clock reads
/// the milliseconds since 1970, past 10^12 since 2001.
#[test]
fn test_cli_fails_a_test_that_fails_on_one_engine_and_names_it() {
    let law = PackageLaw::new();
    let driver = hirsel_native_fixtures::ClosedTestDriver::install(&law);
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
fn wall_clock_reads_the_host(c: Clock) -> Result[(), ()] {
    assert(host.wall_ms(c) > 1000000000000u64)
    Ok(())
}
@test
fn adds() -> Result[(), ()] {
    assert(1u64 + 1 == 2)
    Ok(())
}
"#,
    );
    let run = |cache: &str, options: &[&str], expected| {
        let cache = law.path(cache);
        let mut args = vec![
            "test",
            "app",
            "--backend",
            "eval,cranelift",
            "--test-cache",
            cache.to_str().unwrap(),
            "--json",
        ];
        args.extend(options);
        let (status, stdout, stderr) = driver.run(&law, &args);
        assert_eq!(status, Some(expected), "{stdout}\n{stderr}");
        serde_json::from_str::<serde_json::Value>(&stdout).unwrap()["result"].take()
    };
    let row = |report: &serde_json::Value, test: &str, engine: &str| {
        let definition = format!("local/app@1/main/{test}");
        report["tests"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["definition"] == definition && row["engine"] == engine)
            .unwrap_or_else(|| panic!("no {test} row on {engine}: {report}"))
            .clone()
    };

    // Bug: a failure on one engine is outvoted by a pass on another, or the
    // row names an engine the test passed on.
    let report = run("both", &[], 1);
    let failed = row(&report, "wall_clock_reads_the_host", "eval");
    assert_eq!(failed["passed"], false, "{failed}");
    assert_eq!(failed["failure"]["kind"], "Fail", "{failed}");
    assert_eq!(
        failed["failure"]["detail"], "left = 1, right = 1000000000000",
        "{failed}"
    );
    let repro = shell_words(failed["repro"].as_str().unwrap());
    let at = repro.iter().position(|word| word == "--backend").unwrap();
    assert_eq!(repro[at + 1], "eval", "{failed}");
    for (test, engine) in [
        ("wall_clock_reads_the_host", "cranelift"),
        ("adds", "eval"),
        ("adds", "cranelift"),
    ] {
        let passed = row(&report, test, engine);
        assert_eq!(passed["passed"], true, "{passed}");
    }

    // Bug: a test that passes on every engine fails the run.
    let report = run("adds", &["--exact", "local/app@1/main/adds"], 0);
    assert_eq!(row(&report, "adds", "eval")["passed"], true, "{report}");
    assert_eq!(
        row(&report, "adds", "cranelift")["passed"],
        true,
        "{report}"
    );
}
