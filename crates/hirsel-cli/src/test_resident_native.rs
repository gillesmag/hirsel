/// The server of the resident laws: this toolchain's `hirsel serve`, under
/// the `XDG_RUNTIME_DIR` its law names.
#[test]
#[ignore = "explicit native integration target"]
fn resident_child() {
    // A server that stopped a request over its budget executes this again.
    if std::env::var_os("RESIDENT_CHILD").is_none()
        && std::env::var_os("HIRSEL_RESIDENT_INHERIT").is_none()
    {
        return;
    }
    // SAFETY: no other thread of this child reads or writes the environment yet.
    unsafe { std::env::remove_var("RESIDENT_CHILD") };
    let mut args = vec!["serve".to_owned()];
    if let Some(serve) = std::env::var_os("RESIDENT_CHILD_SERVE") {
        args.extend(serde_json::from_str::<Vec<String>>(serve.to_str().unwrap()).unwrap());
    }
    crate::request::main(hirsel_compiler_id::IDENTITY, args)
}

/// S3 bug law: a test run through the resident compiler gives the rows,
/// verdicts and pass-cache writes of a one-shot run, though the server runs in
/// another directory under another environment. The client runs each test, so
/// a test reads the client's environment (here PWD, which a server does not
/// compare) and its pass is written where the client's run writes it.
#[test]
fn resident_test_session_gives_the_one_shot_run() {
    let law = PackageLaw::new();
    law.manifest("app", "local/app", "1.0.0",
        r#"sources: [("main.hirsel", "main")], dependencies: [], tests: Some(Tests(
    sources: [],
    root_limit: Some(1048576),
    grants: [],
    runs: [
        ("local/app@1/main/reads_pwd", TestRun(grant_change: Some(ReplaceNonDir([Stdout, Env(["PWD"])])))),
    ],
)),"#,
    );
    law.write(
        "app/main.hirsel",
        r#"
@test
fn reads_pwd(e: Env, out: Stdout) -> Result[(), ()] waits {
    match env.get(e, "PWD") {
        Ok(Some(value)) => result.unwrap(stdout.write(out, value)),
        _ => result.unwrap(stdout.write(out, "denied")),
    }
    Ok(())
}
@test
fn determined() -> Result[(), ()] { Ok(()) }
@test
fn error() -> Result[(), ()] { Error(()) }
"#,
    );
    let options = native_options(
        hirsel_compiler_id::IDENTITY,
        Backend::Cranelift,
        law.dir.path(),
    );
    let Link::Driver(cc) = options.link else {
        unreachable!()
    };
    let path = |path: PathBuf| path.canonicalize().unwrap().to_str().unwrap().to_owned();
    let store = law.path("compiler-store");
    let args: Vec<String> = vec![
        "test".into(),
        "app".into(),
        "--libraries".into(),
        law.libraries.to_str().unwrap().into(),
        "--store".into(),
        store.to_str().unwrap().into(),
        "--runtime".into(),
        path(options.runtime),
        "--cc".into(),
        path(cc),
        "--json".into(),
    ];
    let client = law.dir.path().to_owned();
    let elsewhere = law.path("elsewhere");
    std::fs::create_dir(&elsewhere).unwrap();
    let runtime = law.path("runtime");
    // The test launcher exports LD_LIBRARY_PATH for LLVM; the pass planner reads
    // any LD_ variable as an ambient runtime override and runs every test live.
    let shared = |command: &mut std::process::Command| {
        command
            .env_remove("LD_LIBRARY_PATH")
            .env("XDG_CACHE_HOME", law.path("cache"))
            .env("XDG_RUNTIME_DIR", &runtime)
            .env("HIRSEL_TRACE_REQUEST_PHASES", "1");
    };
    let run = |resident: bool| {
        let mut request = hirsel_native_fixtures::process::tape_request_command(&args, &client);
        shared(
            request
                .env("PWD", &client)
                .env("HIRSEL_NO_RESIDENT", if resident { "0" } else { "1" }),
        );
        let (status, stdout, stderr) =
            hirsel_native_fixtures::process::tape_request_output(request);
        let mut report = serde_json::from_str::<serde_json::Value>(&stdout)
            .unwrap_or_else(|e| panic!("{e}: {stdout}\n{stderr}"))["result"]
            .take();
        for row in report["tests"].as_array_mut().unwrap() {
            row.as_object_mut().unwrap().remove("wall_ms");
        }
        (status, report, stderr)
    };
    let one_shot = run(false);
    let rows = one_shot.1["tests"].as_array().unwrap();
    let row = |name: &str| rows.iter().find(|row| row["definition"] == name).unwrap();
    assert_eq!(one_shot.0, Some(1), "{}", one_shot.2);
    assert_eq!(
        row("local/app@1/main/reads_pwd")["stdout"],
        client.to_str().unwrap()
    );
    assert_eq!(row("local/app@1/main/error")["passed"], false);
    assert_eq!(row("local/app@1/main/determined")["passed"], true);
    let cached = |report: &serde_json::Value| {
        let determined = report["tests"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["definition"] == "local/app@1/main/determined")
            .unwrap();
        assert_eq!(determined["source"], "cached");
    };
    cached(&run(false).1);
    assert!(
        !one_shot.2.contains("hirsel-request-phases"),
        "{}",
        one_shot.2
    );
    std::fs::remove_dir_all(&store).unwrap();

    let server = start_resident(&runtime, &elsewhere, shared);
    let served = run(true);
    cached(&run(true).1);
    stop_resident(&runtime, &client, server);
    assert!(
        served.2.contains("hirsel-request-phases"),
        "the server did not serve: {}",
        served.2
    );
    assert_eq!((&served.0, &served.1), (&one_shot.0, &one_shot.1));
}

/// S4 bug law: one server answers every directory and environment. A request
/// from another directory, under an environment the server was not started
/// with, gets a fresh process's answer, and a request that panics fails alone.
/// Two copies of a package, in `one` and `two` with their own default stores,
/// build through a server started in a third directory without the phase
/// trace their clients set; each answer carries the trace (the server took the
/// client's environment) and builds the program a one-shot build does. A
/// request whose serving panics answers 101, the server lives, and the next
/// request is served as before. Red where a server compares whole
/// environments (the clients' trace is refused and they compile themselves)
/// or where a panic ends the server (the third request finds none).
#[test]
fn resident_server_answers_every_directory_and_contains_a_panic() {
    let law = PackageLaw::new();
    for side in ["one", "two"] {
        law.manifest(&format!("{side}/app"), "local/app", "1.0.0", "sources: [(\"main.hirsel\", \"main\")], dependencies: [], program: Some(Program(grants: Some([Stdout]))),");
        law.write(
            &format!("{side}/app/main.hirsel"),
            format!("pub fn main(out: Stdout) -> Result[(), Exit] waits {{\n    result.unwrap(stdout.write(out, \"{side}\\n\"))\n    Ok(())\n}}\n"),
        );
    }
    let options = native_options(
        hirsel_compiler_id::IDENTITY,
        Backend::Cranelift,
        law.dir.path(),
    );
    let Link::Driver(cc) = options.link else {
        unreachable!()
    };
    let path = |path: PathBuf| path.canonicalize().unwrap().to_str().unwrap().to_owned();
    let args: Vec<String> = vec![
        "build".into(),
        "app".into(),
        "--output".into(),
        "program".into(),
        "--libraries".into(),
        law.libraries.to_str().unwrap().into(),
        "--runtime".into(),
        path(options.runtime),
        "--cc".into(),
        path(cc),
    ];
    let runtime = law.path("runtime");
    let shared = |command: &mut std::process::Command| {
        command
            .env("XDG_CACHE_HOME", law.path("cache"))
            .env("XDG_RUNTIME_DIR", &runtime);
    };
    let build = |side: &str, panic: bool, resident: bool| {
        let directory = law.path(side);
        let _ = std::fs::remove_file(directory.join("program"));
        let mut request = hirsel_native_fixtures::process::tape_request_command(&args, &directory);
        shared(&mut request);
        request
            .env("PWD", &directory)
            .env("HIRSEL_NO_RESIDENT", if resident { "0" } else { "1" })
            .env("HIRSEL_TRACE_REQUEST_PHASES", "1");
        if panic {
            request.env("HIRSEL_RESIDENT_LAW_PANIC", "1");
        }
        let (status, stdout, stderr) =
            hirsel_native_fixtures::process::tape_request_output(request);
        let program = std::process::Command::new(directory.join("program"))
            .output()
            .ok();
        let ran = program.map(|run| (run.status.code(), run.stdout));
        ((status, stdout, ran), stderr)
    };
    let one_shot = [build("one", false, false), build("two", false, false)];
    for (side, (answer, stderr)) in ["one", "two"].iter().zip(&one_shot) {
        assert_eq!(answer.0, Some(0), "{stderr}");
        assert_eq!(
            answer.2,
            Some((Some(0), format!("{side}\n").into_bytes())),
            "{stderr}"
        );
        assert!(!stderr.contains("hirsel-request-phases"), "{stderr}");
    }

    let elsewhere = law.path("elsewhere");
    std::fs::create_dir(&elsewhere).unwrap();
    let mut server = start_resident(&runtime, &elsewhere, shared);
    for (n, side) in ["one", "two"].into_iter().enumerate() {
        let (answer, stderr) = build(side, false, true);
        assert!(
            stderr.contains("hirsel-request-phases"),
            "{side} was not served: {stderr}"
        );
        assert_eq!(answer, one_shot[n].0, "{side}: {stderr}");
    }
    let (panicked, stderr) = build("two", true, true);
    assert_eq!(panicked.0, Some(101), "{stderr}");
    assert!(
        server.try_wait().unwrap().is_none(),
        "the panic ended the server"
    );
    let (answer, stderr) = build("one", false, true);
    assert!(
        stderr.contains("hirsel-request-phases"),
        "one was not served after the panic: {stderr}"
    );
    assert_eq!(answer, one_shot[0].0, "{stderr}");
    stop_resident(&runtime, &elsewhere, server);
}

/// Bug law (3204 / T4): an explicit `HIRSEL_RESIDENT_CPU_SECONDS` cap stops a
/// request that computes past it (exiting 71 naming the budget), recycles the
/// server in place, and serves queued clients on the restarted server without
/// falling back silently to one-shot.
#[test]
fn resident_server_stops_a_request_over_its_budget_and_serves_the_others() {
    let law = PackageLaw::new();
    law.manifest("app", "local/app", "1.0.0", "sources: [(\"main.hirsel\", \"main\")], dependencies: [], program: Some(Program(grants: Some([Stdout]))),");
    law.write(
        "app/main.hirsel",
        "pub fn main(out: Stdout) -> Result[(), Exit] waits {\n    result.unwrap(stdout.write(out, \"small\\n\"))\n    Ok(())\n}\n",
    );
    let options = native_options(
        hirsel_compiler_id::IDENTITY,
        Backend::Cranelift,
        law.dir.path(),
    );
    let Link::Driver(cc) = options.link else {
        unreachable!()
    };
    let path = |path: PathBuf| path.canonicalize().unwrap().to_str().unwrap().to_owned();
    let args: Vec<String> = vec![
        "build".into(),
        "app".into(),
        "--output".into(),
        "program".into(),
        "--libraries".into(),
        law.libraries.to_str().unwrap().into(),
        "--runtime".into(),
        path(options.runtime),
        "--cc".into(),
        path(cc),
    ];
    let runtime = law.path("runtime");
    let shared = |command: &mut std::process::Command| {
        command
            .env("XDG_CACHE_HOME", law.path("cache"))
            .env("XDG_RUNTIME_DIR", &runtime);
    };
    let request = |output: &str, env: &[(&str, &str)]| {
        let mut request = hirsel_native_fixtures::process::tape_request_command(
            &[&args[..3], &[output.to_owned()], &args[4..]].concat(),
            law.dir.path(),
        );
        shared(&mut request);
        request
            .env("PWD", law.dir.path())
            .env("HIRSEL_NO_RESIDENT", "0")
            .env("HIRSEL_TRACE_REQUEST_PHASES", "1")
            .envs(env.iter().copied());
        request
    };
    let ran = |program: &str| {
        let run = std::process::Command::new(law.path(program))
            .output()
            .unwrap();
        (run.status.code(), run.stdout)
    };
    let elsewhere = law.path("elsewhere");
    std::fs::create_dir(&elsewhere).unwrap();
    let mut server = start_resident(&runtime, &elsewhere, shared);

    let slow = request(
        "slow",
        &[
            ("HIRSEL_RESIDENT_LAW_SPIN", "120"),
            ("HIRSEL_RESIDENT_CPU_SECONDS", "2"),
        ],
    )
    .stdout(std::process::Stdio::piped())
    .stderr(std::process::Stdio::piped())
    .spawn()
    .unwrap();
    std::thread::sleep(std::time::Duration::from_millis(300));
    // Queued behind `slow`; when `slow` exceeds its explicit 2 s cap and the
    // server recycles in place, `small` reconnects and is served by the resident.
    let (status, stdout, stderr) =
        hirsel_native_fixtures::process::tape_request_output(request("small", &[]));
    assert_eq!(status, Some(0), "{stdout}\n{stderr}");
    assert!(
        stderr.contains("hirsel-request-phases"),
        "queued build fell back to one-shot instead of reconnecting to recycled server: {stderr}"
    );
    assert_eq!(ran("small"), (Some(0), b"small\n".to_vec()));

    let slow = slow.wait_with_output().unwrap();
    let slow_stderr = String::from_utf8_lossy(&slow.stderr);
    assert_eq!(
        slow.status.code(),
        Some(hirsel_guard::EXIT_STATUS),
        "{slow_stderr}"
    );
    assert!(
        slow_stderr.contains("passed its budget of 2 CPU seconds"),
        "{slow_stderr}"
    );
    assert!(
        !law.path("slow").exists(),
        "the stopped request built its program"
    );

    assert!(
        server.try_wait().unwrap().is_none(),
        "stopping the request ended the server"
    );
    let (status, stdout, stderr) =
        hirsel_native_fixtures::process::tape_request_output(request("after", &[]));
    assert_eq!(status, Some(0), "{stdout}\n{stderr}");
    assert!(
        stderr.contains("hirsel-request-phases"),
        "the server did not serve after it stopped a request: {stderr}"
    );
    assert_eq!(ran("after"), (Some(0), b"small\n".to_vec()));
    stop_resident(&runtime, &elsewhere, server);
}

/// T4 concurrency law: two concurrent compile requests (the first taking longer
/// than the old 2 s patience limit) both complete through the resident compiler
/// in FIFO order on the same server PID without falling back to one-shot.
#[test]
fn two_concurrent_compile_requests_both_complete_through_the_resident() {
    let law = PackageLaw::new();
    law.manifest("app", "local/app", "1.0.0", "sources: [(\"main.hirsel\", \"main\")], dependencies: [], program: Some(Program(grants: Some([Stdout]))),");
    law.write(
        "app/main.hirsel",
        "pub fn main(out: Stdout) -> Result[(), Exit] waits {\n    result.unwrap(stdout.write(out, \"ok\\n\"))\n    Ok(())\n}\n",
    );
    let options = native_options(
        hirsel_compiler_id::IDENTITY,
        Backend::Cranelift,
        law.dir.path(),
    );
    let Link::Driver(cc) = options.link else {
        unreachable!()
    };
    let path = |path: PathBuf| path.canonicalize().unwrap().to_str().unwrap().to_owned();
    let runtime = law.path("runtime");
    let shared = |command: &mut std::process::Command| {
        command
            .env("XDG_CACHE_HOME", law.path("cache"))
            .env("XDG_RUNTIME_DIR", &runtime);
    };
    let make_cmd = |output: &str, delay_ms: Option<&str>| {
        let args: Vec<String> = vec![
            "build".into(),
            "app".into(),
            "--output".into(),
            output.into(),
            "--libraries".into(),
            law.libraries.to_str().unwrap().into(),
            "--runtime".into(),
            path(options.runtime.clone()),
            "--cc".into(),
            path(cc.clone()),
        ];
        let mut request =
            hirsel_native_fixtures::process::tape_request_command(&args, law.dir.path());
        shared(&mut request);
        request
            .env("PWD", law.dir.path())
            .env("HIRSEL_NO_RESIDENT", "0")
            .env("HIRSEL_TRACE_REQUEST_PHASES", "1");
        if let Some(ms) = delay_ms {
            request.env("HIRSEL_RESIDENT_LAW_DELAY_MS", ms);
        }
        request
    };
    let elsewhere = law.path("elsewhere");
    std::fs::create_dir(&elsewhere).unwrap();
    let server = start_resident(&runtime, &elsewhere, shared);

    let first_cmd = make_cmd("first", Some("2500"));
    let second_cmd = make_cmd("second", None);
    let first =
        std::thread::spawn(move || hirsel_native_fixtures::process::tape_request_output(first_cmd));
    std::thread::sleep(std::time::Duration::from_millis(300));
    let second = hirsel_native_fixtures::process::tape_request_output(second_cmd);
    let first = first.join().unwrap();
    stop_resident(&runtime, &elsewhere, server);

    let trace_pid = |stderr: &str| -> u64 {
        let line = stderr
            .lines()
            .find_map(|l| l.strip_prefix("hirsel-request-phases "))
            .unwrap_or_else(|| panic!("request was not served by resident: {stderr}"));
        let value: serde_json::Value = serde_json::from_str(line).unwrap();
        value["pid"].as_u64().unwrap()
    };
    assert_eq!(first.0, Some(0), "{}\n{}", first.1, first.2);
    assert_eq!(second.0, Some(0), "{}\n{}", second.1, second.2);
    assert_eq!(
        trace_pid(&first.2),
        trace_pid(&second.2),
        "both concurrent requests must be served by the same resident server"
    );
    for out in ["first", "second"] {
        let ran = std::process::Command::new(law.path(out)).output().unwrap();
        assert_eq!((ran.status.code(), ran.stdout), (Some(0), b"ok\n".to_vec()));
    }
}

/// T4 opt-out & check-routing law: `HIRSEL_NO_RESIDENT=1` spawns no daemon and
/// runs in-process even when a server is absent or running; invalid values fail
/// with status 2; `hirsel check` routes through the resident when enabled.
#[test]
fn resident_opt_out_spawns_no_daemon_and_check_routes_through_resident() {
    let law = PackageLaw::new();
    law.manifest(
        "app",
        "local/app",
        "1.0.0",
        "sources: [(\"main.hirsel\", \"main\")], dependencies: [],",
    );
    law.write("app/main.hirsel", "pub fn answer() -> u64 { 42u64 }\n");
    let runtime = law.path("runtime");
    let shared = |command: &mut std::process::Command| {
        command
            .env("XDG_CACHE_HOME", law.path("cache"))
            .env("XDG_RUNTIME_DIR", &runtime);
    };
    let check_cmd = |no_resident: &str| {
        let args: Vec<String> = vec![
            "check".into(),
            "app".into(),
            "--libraries".into(),
            law.libraries.to_str().unwrap().into(),
        ];
        let mut request =
            hirsel_native_fixtures::process::tape_request_command(&args, law.dir.path());
        shared(&mut request);
        request
            .env("PWD", law.dir.path())
            .env("HIRSEL_NO_RESIDENT", no_resident)
            .env("HIRSEL_TRACE_REQUEST_PHASES", "1");
        hirsel_native_fixtures::process::tape_request_output(request)
    };

    // Opt-out runs in-process and leaves no runtime socket or lock behind.
    let (status, stdout, stderr) = check_cmd("1");
    assert_eq!(status, Some(0), "{stdout}\n{stderr}");
    assert!(!stderr.contains("hirsel-request-phases"), "{stderr}");
    assert!(
        !runtime.join("hirsel").exists(),
        "HIRSEL_NO_RESIDENT=1 must not create a resident runtime directory or spawn a daemon"
    );

    // Invalid value refuses with exit status 2.
    let (status, _stdout, stderr) = check_cmd("bogus");
    assert_eq!(status, Some(2), "{stderr}");
    assert!(stderr.contains("HIRSEL_NO_RESIDENT"), "{stderr}");

    // With a resident running, `check` routes through it when enabled and bypasses it under opt-out.
    let elsewhere = law.path("elsewhere");
    std::fs::create_dir(&elsewhere).unwrap();
    let server = start_resident(&runtime, &elsewhere, shared);
    let (status, stdout, stderr) = check_cmd("0");
    assert_eq!(status, Some(0), "{stdout}\n{stderr}");
    assert!(
        stderr.contains("hirsel-request-phases"),
        "hirsel check must route through the resident compiler: {stderr}"
    );
    let (status, stdout, stderr) = check_cmd("1");
    assert_eq!(status, Some(0), "{stdout}\n{stderr}");
    assert!(
        !stderr.contains("hirsel-request-phases"),
        "HIRSEL_NO_RESIDENT=1 must bypass an existing resident compiler: {stderr}"
    );
    stop_resident(&runtime, &elsewhere, server);
}

/// A server whose `host.compiler.resident.budget` is below any working set
/// must keep the set it just served. Replay fixed-size edits in two functions,
/// a size change that needs LLD, and a patch over the new layout. Each request
/// executes and matches a full link from a separate store.
#[test]
fn resident_server_keeps_the_served_set_over_its_memory_cap() {
    let law = PackageLaw::new();
    law.manifest("app", "local/app", "1.0.0", "sources: [(\"main.hirsel\", \"main\")], dependencies: [], program: Some(Program(grants: Some([Stdout]))),");
    let source = |left: &str, right: &str| {
        law.write(
            "app/main.hirsel",
            format!(
                r#"fn left(out: Stdout) waits {{
    result.unwrap(stdout.write(out, "{left}\n"))
}}
fn right(out: Stdout) waits {{
    result.unwrap(stdout.write(out, "{right}\n"))
}}
pub fn main(out: Stdout) -> Result[(), Exit] waits {{
    left(out)
    right(out)
    Ok(())
}}
"#
            ),
        );
    };
    let options = native_options(
        hirsel_compiler_id::IDENTITY,
        Backend::Cranelift,
        law.dir.path(),
    );
    let Link::Driver(cc) = options.link else {
        unreachable!()
    };
    // A caller-defined link symbol requires the general link editor; this
    // exercises its resident patch state even on hosts with an atom container.
    let cc = match hirsel_core_driver::host::HOST_TARGET.object_format() {
        hirsel_core_layout::ObjectFormat::Elf => hirsel_driver_fixtures::appending_driver(
            law.dir.path(),
            "cc-with-symbol",
            "-Wl,--defsym=resident_law_marker=1",
        ),
        hirsel_core_layout::ObjectFormat::MachO => cc,
    };
    let path = |path: PathBuf| path.canonicalize().unwrap().to_str().unwrap().to_owned();
    let args: Vec<String> = vec![
        "build".into(),
        "app".into(),
        "--output".into(),
        "program".into(),
        "--json".into(),
        "--libraries".into(),
        law.libraries.to_str().unwrap().into(),
        "--runtime".into(),
        path(options.runtime),
        "--cc".into(),
        path(cc),
    ];
    let runtime = law.path("runtime");
    let one_shot_runtime = law.path("one-shot-runtime");
    std::fs::create_dir(&one_shot_runtime).unwrap();
    let shared = |command: &mut Command| {
        command.env("XDG_CACHE_HOME", law.path("cache"));
    };
    let directory = law.dir.path();
    let output = law.path("program");
    let build = |runtime: &Path, store: &str, resident: bool| {
        let _ = std::fs::remove_file(&output);
        let mut args = args.clone();
        args.extend(["--store".into(), law.path(store).to_str().unwrap().into()]);
        let mut request = hirsel_native_fixtures::process::tape_request_command(&args, directory);
        shared(&mut request);
        request
            .env("XDG_RUNTIME_DIR", runtime)
            .env("PWD", directory)
            .env("HIRSEL_NO_RESIDENT", if resident { "0" } else { "1" })
            .env("HIRSEL_TRACE_REQUEST_PHASES", "1");
        let (status, stdout, stderr) =
            hirsel_native_fixtures::process::tape_request_output(request);
        assert_eq!(status, Some(0), "{stdout}\n{stderr}");
        let report: serde_json::Value =
            serde_json::from_str(&stdout).unwrap_or_else(|e| panic!("{e}: {stdout}\n{stderr}"));
        let work = stderr
            .lines()
            .filter_map(|line| line.strip_prefix("hirsel-build-work "))
            .map(|work| serde_json::from_str::<serde_json::Value>(work).unwrap())
            .find_map(|work| work.get("native").cloned())
            .unwrap_or_else(|| panic!("missing build trace: {stderr}"));
        let program = std::fs::read(&output).unwrap();
        let ran = Command::new(&output).output().unwrap();
        assert!(ran.status.success(), "{ran:?}");
        (report, work, program, ran.stdout, stderr)
    };

    let mut server = start_resident_serving(
        &runtime,
        directory,
        &["--set", "host.compiler.resident.budget=1"],
        shared,
    );
    for (left, right, route, decline) in [
        ("one", "bad", "first_full", Some("no_predecessor")),
        ("two", "red", "patch", None),
        ("six", "longer", "fallback", Some("unplaceable_edit")),
        ("ten", "yellow", "patch", None),
    ] {
        source(left, right);
        let (report, work, image, ran, stderr) = build(&runtime, "resident-store", true);
        let edit = format!("{left}/{right}");
        assert!(stderr.contains("hirsel-request-phases"), "{edit}: {stderr}");
        assert_eq!(work["link_route"], route, "{edit}: {stderr}");
        assert_eq!(work["link_decline"].as_str(), decline, "{edit}: {stderr}");
        assert_eq!(
            report["result"]["native"]["reach"]["link_patched"],
            u64::from(route == "patch"),
            "{edit}: {stderr}"
        );
        let expected = format!("{left}\n{right}\n").into_bytes();
        assert_eq!(ran, expected, "{edit}");
        let (_, clean_work, clean, ran, stderr) = build(&one_shot_runtime, "one-shot-store", false);
        assert!(
            !stderr.contains("hirsel-request-phases"),
            "{edit}: {stderr}"
        );
        assert_eq!(clean_work["link_route"], "full", "{edit}: {stderr}");
        assert!(
            image == clean,
            "{edit}: resident image differs from clean LLD"
        );
        assert_eq!(ran, expected, "{edit}");
        assert!(
            server.try_wait().unwrap().is_none(),
            "the server retired over its cap after {edit}"
        );
    }
    stop_resident(&runtime, directory, server);
}

/// Bug law: a server that keeps no working set beside the one it serves
/// (`host.compiler.resident.budget=1`) builds distinct packages in turn at the peak of the
/// largest alone. The oracle is each package's peak on a fresh server: three
/// generated packages of 4,000 functions are each built on a server of their
/// own, then all on one server, every build reading the same warm caches. The
/// one server's peak (its `ru_maxrss` when it exits) stays within the largest
/// fresh peak plus a quarter (allocator noise). Red where the set served
/// before a request is kept through it, so the next package's set lands on
/// top of it (half a working set more at this size): the server that fitted
/// its memory only after each request, which a deploy's five packages took
/// past its memory limit.
#[test]
fn resident_server_peak_over_distinct_packages_is_the_largest_alone() {
    use std::fmt::Write;
    const PACKAGES: usize = 3;
    const FUNCTIONS: usize = 4000;
    let law = PackageLaw::new();
    for k in 0..PACKAGES {
        let name = format!("p{k}");
        law.manifest(&name, &format!("local/{name}"), "1.0.0", "sources: [(\"main.hirsel\", \"main\")], dependencies: [], program: Some(Program(grants: Some([Stdout]))),");
        let mut source = String::new();
        for i in 0..FUNCTIONS {
            writeln!(
                source,
                "fn f{i}(x: u64) -> u64 {{\n    x * {}u64 + {k}u64\n}}",
                i + k * 100_000
            )
            .unwrap();
        }
        source.push_str("pub fn main(out: Stdout) -> Result[(), Exit] waits {\n");
        for i in 0..FUNCTIONS {
            writeln!(source, "    let _ = f{i}({i}u64)").unwrap();
        }
        source.push_str("    result.unwrap(stdout.write(out, \"p\\n\"))\n    Ok(())\n}\n");
        law.write(&format!("{name}/main.hirsel"), source);
    }
    let options = native_options(
        hirsel_compiler_id::IDENTITY,
        Backend::Cranelift,
        law.dir.path(),
    );
    let Link::Driver(cc) = options.link else {
        unreachable!()
    };
    let path = |path: PathBuf| path.canonicalize().unwrap().to_str().unwrap().to_owned();
    let (runtime_archive, cc) = (path(options.runtime), path(cc));
    let directory = law.dir.path().to_owned();
    let runtime = law.path("runtime");
    let shared = |command: &mut std::process::Command| {
        command
            .env("XDG_CACHE_HOME", law.path("cache"))
            .env("XDG_RUNTIME_DIR", &runtime);
    };
    // Build package `k`, served when `served` (a server listens under
    // `runtime`), else one-shot under a runtime directory no server uses.
    let build = |k: usize, served: bool| {
        let args: Vec<String> = vec![
            "build".into(),
            format!("p{k}"),
            "--output".into(),
            format!("program{k}"),
            "--libraries".into(),
            law.libraries.to_str().unwrap().into(),
            "--runtime".into(),
            runtime_archive.clone(),
            "--cc".into(),
            cc.clone(),
        ];
        let mut request = hirsel_native_fixtures::process::tape_request_command(&args, &directory);
        shared(&mut request);
        if !served {
            request.env("XDG_RUNTIME_DIR", law.path("one-shot"));
        }
        request
            .env("PWD", &directory)
            .env("HIRSEL_NO_RESIDENT", if served { "0" } else { "1" })
            .env("HIRSEL_TRACE_REQUEST_PHASES", "1");
        let (status, stdout, stderr) =
            hirsel_native_fixtures::process::tape_request_output(request);
        assert_eq!(status, Some(0), "p{k}: {stdout}\n{stderr}");
        assert_eq!(
            stderr.contains("hirsel-request-phases"),
            served,
            "p{k}: {stderr}"
        );
    };
    // Stop the server and read its peak resident size from wait4.
    let peak = |server: std::process::Child| -> i64 {
        let mut stop = hirsel_native_fixtures::process::tape_request_command(
            &["serve".into(), "--stop".into()],
            &directory,
        );
        stop.env("XDG_RUNTIME_DIR", &runtime);
        let (stopped, stdout, stderr) = hirsel_native_fixtures::process::tape_request_output(stop);
        assert_eq!(stopped, Some(0), "{stdout}\n{stderr}");
        let (status, peak) = wait_peak(server);
        assert_eq!(status, Some(0));
        peak
    };
    let serve = ["--set", "host.compiler.resident.budget=1"];
    for k in 0..PACKAGES {
        build(k, false);
    }
    // Each package's peak on a fresh server.
    let fresh: Vec<i64> = (0..PACKAGES)
        .map(|k| {
            let server = start_resident_serving(&runtime, &directory, &serve, shared);
            build(k, true);
            peak(server)
        })
        .collect();
    let server = start_resident_serving(&runtime, &directory, &serve, shared);
    for k in 0..PACKAGES {
        build(k, true);
    }
    let together = peak(server);
    let largest = fresh.iter().copied().max().unwrap();
    assert!(
        together <= largest + largest / 4,
        "one server peaked at {together} over {PACKAGES} packages; alone each peaked at {fresh:?}"
    );
}

fn overlapping_tests(functions: usize, tests: usize, prefix: &str) -> PackageLaw {
    use std::fmt::Write as _;
    let law = PackageLaw::new();
    law.manifest("app", "local/app", "1.0.0",
        r#"sources: [("main.hirsel", "main")], dependencies: [], tests: Some(Tests(sources: [], root_limit: Some(1048576), grants: [], runs: [])),"#);
    let mut source = String::new();
    for i in 0..functions {
        writeln!(source, "fn {prefix}{i}(x: u64) -> u64 {{ x + 1u64 }}").unwrap();
    }
    source.push_str("fn common(x0: u64) -> u64 {\n");
    for i in 0..functions {
        writeln!(source, "    let x{} = {prefix}{i}(x{i})", i + 1).unwrap();
    }
    writeln!(source, "    x{functions}\n}}").unwrap();
    for i in 0..tests {
        writeln!(source, "@test\nfn law_{i:03}() -> Result[(), ()] {{ if common(0u64) == {functions}u64 {{ Ok(()) }} else {{ Error(()) }} }}").unwrap();
    }
    law.write("app/main.hirsel", source);
    law
}

/// Bug law: `test --link-only --backend llvm` stages every selected test before
/// it drops the checked product, and the staged set must not grow memory with
/// the test count. The oracle is the same request selecting one test: the
/// whole package's peak stays within the one test's peak plus a quarter
/// (allocator noise). Red where each staged development build keeps its
/// emission rows, source map and revisions resident until the links (store's
/// 781 tests passed the 4 GiB limit on the Darwin corpus job).
#[test]
fn link_only_llvm_peak_over_many_tests_is_one_tests() {
    const TESTS: usize = 128;
    const FUNCTIONS: usize = 1024;
    let law = overlapping_tests(FUNCTIONS, TESTS, &"stage_".repeat(48));
    let Link::Driver(cc) = hirsel_core_driver::test_fixtures::test_link() else {
        unreachable!()
    };
    let measure = |exact: bool| {
        let mut args = vec!["test", "app", "--link-only", "--backend", "llvm", "--json"];
        args.extend(["--cc", cc.to_str().unwrap()]);
        if exact {
            args.extend(["--exact", "local/app@1/main/law_000"]);
        }
        let report = law.path("linked.json");
        let mut command = law.command(&args, "packages");
        command.stdout(std::fs::File::create(&report).unwrap());
        let (status, stderr, peak) = peak_rss(command);
        assert_eq!(status, Some(0), "{stderr}");
        let report = std::fs::read_to_string(report).unwrap();
        let report = serde_json::from_str::<serde_json::Value>(
            report
                .rsplit(hirsel_native_fixtures::process::CHILD_MARK)
                .next()
                .unwrap(),
        )
        .unwrap()["result"]
            .take();
        let tests = report["tests"].as_array().unwrap();
        assert_eq!(tests.len(), if exact { 1 } else { TESTS }, "{report}");
        assert!(tests.iter().all(|row| row["linked"] == true), "{report}");
        peak
    };
    let one = measure(true);
    let all = measure(false);
    assert!(
        all <= one + one / 4,
        "peak RSS in KiB: one test {one}, {TESTS} tests {all}"
    );
}

/// Eight independent cold builds used to start a full instance pool each. They
/// must build and execute under the same compiler grant on a wide host.
#[test]
fn parallel_test_builds_fit_one_process_grant() {
    let law = overlapping_tests(64, 8, "f");
    let Link::Driver(cc) = hirsel_core_driver::test_fixtures::test_link() else {
        unreachable!()
    };
    let args = [
        "test",
        "app",
        "-j",
        "8",
        "--json",
        "--cc",
        cc.to_str().unwrap(),
    ];
    let mut command = law.command(&args, "packages");
    command.env("HIRSEL_MEMORY_LIMIT", "512M");
    let stdout = PackageLaw::pass(PackageLaw::output(command));
    let report = serde_json::from_str::<serde_json::Value>(&stdout).unwrap()["result"].take();
    let outcomes: Vec<_> = report["tests"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| {
            (
                row["definition"].as_str().unwrap().to_owned(),
                row["passed"].as_bool().unwrap(),
            )
        })
        .collect();
    let expected: Vec<_> = (0..8)
        .map(|i| (format!("local/app@1/main/law_{i:03}"), true))
        .collect();
    assert_eq!(outcomes, expected);
}

/// Each test reaches the same functions. Long definition paths make the cost
/// of retaining and encoding a separate graph per test visible in a small package.
#[test]
fn package_test_plans_share_overlapping_closures() {
    const TESTS: usize = 512;
    let law = overlapping_tests(96, TESTS, &"part_".repeat(168));
    let Link::Driver(cc) = hirsel_core_driver::test_fixtures::test_link() else {
        unreachable!()
    };
    let measure = |exact: bool| {
        let mut args = vec!["test", "app", "--explain", "--cc", cc.to_str().unwrap()];
        if exact {
            args.extend(["--exact", "local/app@1/main/law_000"]);
        }
        let report = law.path("plan.txt");
        let mut command = law.command(&args, "packages");
        command.stdout(std::fs::File::create(&report).unwrap());
        let (status, stderr, peak) = peak_rss(command);
        assert_eq!(status, Some(0), "{stderr}");
        let plan = std::fs::read_to_string(report).unwrap();
        assert_eq!(
            plan.lines()
                .filter(|l| l.starts_with("execute local/app@1/main/law_"))
                .count(),
            if exact { 1 } else { TESTS }
        );
        peak
    };
    let one = measure(true);
    let all = measure(false);
    assert!(
        all <= one + 96 * 1024,
        "peak RSS in KiB: one test {one}, full package {all}"
    );
}
