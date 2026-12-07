/// S6's JSON/Args/Tasks run replays after its input grant is removed; diagnose
/// names the first divergent request's rebound source, and show is standalone.
#[test]
#[ignore = "explicit native integration target"]
fn recording_cli_replays() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let app = dir.path().join("app");
    let data = dir.path().join("data");
    std::fs::create_dir(&app).unwrap();
    std::fs::create_dir(&data).unwrap();
    let source = include_str!("../../../../core/front/fixtures/recording/cli.hirsel");
    std::fs::write(app.join("main.hirsel"), source).unwrap();
    std::fs::write(data.join("input.json"), b"{\"answer\":42}\n").unwrap();
    let tape = dir.path().join("run.tape");
    let runtime = env_record_runtime();
    let llvm = PathBuf::from(std::env::var_os("LLVM_SYS_231_PREFIX").unwrap());
    let common = vec![
        "--runtime".to_owned(),
        runtime.display().to_string(),
        "--cc".into(),
        llvm.join("bin/clang").display().to_string(),
        "--libraries".into(),
        root.join("core").display().to_string(),
        "--source-core".into(),
        "--source-std".into(),
        "--store".into(),
        dir.path().join("cache").display().to_string(),
    ];
    let invoke = |command: &str, extra: Vec<String>| {
        let mut args = command
            .split_ascii_whitespace()
            .map(str::to_owned)
            .collect::<Vec<_>>();
        args.push(app.display().to_string());
        args.extend(common.clone());
        args.extend(extra);
        hirsel_native_fixtures::process::tape_request(&args, dir.path())
    };
    let record = vec![
        "--dir".into(),
        data.display().to_string(),
        "--grant".into(),
        "Clock".into(),
        "--grant".into(),
        "Tasks".into(),
        "--grant".into(),
        "Stdout".into(),
        "--record".into(),
        tape.display().to_string(),
        "--".into(),
        "recorded".into(),
    ];
    let (code, out, err) = invoke("run", record.clone());
    assert_eq!(
        (code, out),
        (Some(0), "{\"answer\":42}\n".to_owned()),
        "record: {err}"
    );
    let bytes = std::fs::read(&tape).unwrap();
    let (code, _, _) = invoke("run", record);
    assert_ne!(code, Some(0), "record never overwrites an existing tape");
    assert_eq!(std::fs::read(&tape).unwrap(), bytes);
    std::fs::remove_dir_all(&data).unwrap();
    let replay = vec!["--tape".into(), tape.display().to_string()];
    let (code, out, err) = invoke("tape replay", replay.clone());
    assert_eq!(
        (code, out),
        (Some(0), String::new()),
        "replay with no grants: {err}"
    );
    assert_eq!(std::fs::read(&tape).unwrap(), bytes);
    profile_fixture_replay(&common, &app, &tape);

    let export_file = dir.path().join("export.txt");
    let shown = vec![
        "tape".to_owned(),
        "inspect".into(),
        tape.display().to_string(),
        "--include-credentials".into(),
        "--out".into(),
        export_file.display().to_string(),
    ];
    let (code, _, err) = hirsel_native_fixtures::process::tape_request(&shown, dir.path());
    assert_eq!(code, Some(0), "export: {err}");
    let out = std::fs::read_to_string(export_file).unwrap();
    assert!(
        out.contains(&format!("format {}", hirsel_tape_format::FORMAT))
            && out.contains("GRANT")
            && out.contains("END")
    );
    assert!(!out.contains("site"));
    // Random already exists in the provider ABI. Its payload must also replay,
    // including DATA continuation, rather than leave the carrier empty.
    let random = "pub fn main(r: Random, out: Stdout) -> Result[(), Exit] { let mut b: Bytes = list.with_capacity(70000); list.fill(mut b, 70000, 0u8); host.random(r, mut b); if list.len(b) != 70000u64 { return Error(Exit(status: 6)) }; result.unwrap(stdout.write_bytes(out, b)); Ok(()) }";
    std::fs::write(app.join("main.hirsel"), random).unwrap();
    let random_tape = dir.path().join("random.tape");
    let (code, _, err) = invoke(
        "run",
        vec![
            "--grant".into(),
            "Random".into(),
            "--grant".into(),
            "Stdout".into(),
            "--record".into(),
            random_tape.display().to_string(),
        ],
    );
    assert_eq!(code, Some(0), "random record: {err}");
    let (code, out, err) = invoke(
        "tape replay",
        vec!["--tape".into(), random_tape.display().to_string()],
    );
    assert_eq!(
        (code, out),
        (Some(0), String::new()),
        "random replay: {err}"
    );
    use hirsel_tape_format::{Frame, op};
    let draws: Vec<_> = rl8_root_frames(&random_tape)
        .into_iter()
        .filter_map(|frame| match frame {
            Frame::Op {
                op: op::RANDOM,
                args,
                out,
                ..
            } => Some((args.recorded_spare(), out.written, out.payload.len())),
            _ => None,
        })
        .collect();
    assert_eq!(draws, [(Some([70000, 0]), Some(70000), 70000)]);
    profile_fixture_replay(&common, &app, &random_tape);
    std::fs::write(
        app.join("main.hirsel"),
        source.replace("\"input.json\"", "\"other.json\""),
    )
    .unwrap();
    let (code, _, err) = invoke("tape replay", replay.clone());
    assert_eq!(code, Some(2), "{err}");
    assert!(err.contains("replay: refused: revision"), "{err}");
    let mut across = replay;
    across.push("--diagnose".into());
    let (code, _, err) = invoke("tape replay", across);
    assert_eq!(code, Some(1), "{err}");
    assert!(
        err.contains("replay: revision differs")
            && err.contains("replay: Diverged(Arg) at ")
            && err.contains("file.hirsel:"),
        "{err}"
    );
    assert_eq!(std::fs::read(&tape).unwrap(), bytes);
}

fn inspect_cli() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let app = dir.path().join("app");
    std::fs::create_dir(&app).unwrap();
    let file = app.join("main.hirsel");
    let source = r#"
pub opaque type Token {
    private_word: u64,
}
pub fn echo[T: plain](x: T, output: Stdout) -> T waits {
    result.unwrap(stdout.write(output, "echo"))
    x
}

fn base() -> u64 { 7u64 }
fn middle() -> u64 { base() }
const ANSWER: u64 = 11u64
fn folded() -> u64 { ANSWER }
fn orphan() {}

pub fn main() -> Result[(), Exit] { Ok(()) }

@test fn from_base() -> Result[(), ()] {
    if middle() >= 7u64 { Ok(()) } else { Error(()) }
}
@test fn from_constant() -> Result[(), ()] {
    if folded() >= 11u64 { Ok(()) } else { Error(()) }
}
@test fn independent() -> Result[(), ()] { Ok(()) }
"#;
    std::fs::write(&file, source).unwrap();
    let runtime = root.join(std::env::var_os("HIRSEL_CORE_RT_ARCHIVE").unwrap());
    let llvm = PathBuf::from(std::env::var_os("LLVM_SYS_231_PREFIX").unwrap());
    let command = |name: &str, package: &Path, args: &[&str]| {
        let mut invocation = vec![
            name.into(),
            package.display().to_string(),
            "--libraries".into(),
            root.join("core").display().to_string(),
            "--source-core".into(),
        ];
        invocation.extend(args.iter().map(|s| (*s).to_owned()));
        // The test launcher exports LD_LIBRARY_PATH for LLVM; the pass planner
        // reads any LD_ variable as an ambient runtime override and runs live.
        let output = hirsel_native_fixtures::process::tape_request_command(&invocation, dir.path())
            .env("XDG_CACHE_HOME", dir.path().join("cache"))
            .env_remove("LD_LIBRARY_PATH")
            .output()
            .unwrap();
        let out = String::from_utf8(output.stdout).unwrap();
        assert_eq!(
            output.status.code(),
            Some(0),
            "{invocation:?}\n{out}\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
        out.split_once(hirsel_native_fixtures::process::CHILD_MARK)
            .unwrap()
            .1
            .to_owned()
    };
    let inspect = |args| command("inspect", &app, args);
    let interface: serde_json::Value = serde_json::from_str::<serde_json::Value>(&inspect(&[
        "--interface",
        "--json",
    ]))
    .unwrap()["result"]
        .clone();
    assert_eq!(
        interface,
        serde_json::json!({
            "version": 1,
            "package": {"name": "local/app", "version": "1"},
            "modules": [{"path": ["main"], "extends_core": false, "items": [
                {"definition": "local/app@1/main/Token", "name": "Token", "kind": "type", "signature": "pub opaque type Token"},
                {"definition": "local/app@1/main/echo", "name": "echo", "kind": "function", "signature": "pub fn echo[T: plain](x: T, output: Stdout) -> T waits"},
                {"definition": "local/app@1/main/main", "name": "main", "kind": "function", "signature": "pub fn main() -> Result[(), Exit]"}
            ]}],
        })
    );
    assert_eq!(
        inspect(&["--dependents", "main/base"]),
        "local/app@1/main/middle\n"
    );
    assert_eq!(
        inspect(&["--dependents", "local/app@1/main/base", "--transitive"]),
        "local/app@1/main/from_base\nlocal/app@1/main/middle\n",
    );
    assert_eq!(
        inspect(&["--unused"]),
        "local/app@1/main/Token\nlocal/app@1/main/echo\nlocal/app@1/main/orphan\n",
    );
    let library = inspect(&["--unused", "--library"]);
    assert!(
        library
            .lines()
            .any(|line| line == "local/app@1/main/orphan")
    );
    assert!(!library.lines().any(|line| line == "local/app@1/main/echo"));

    let executed = || {
        let clang = llvm.join("bin/clang");
        let output = serde_json::from_str::<serde_json::Value>(&command(
            "test",
            &app,
            &[
                "--json",
                "--set",
                "tests.root_limit=1048576",
                "--runtime",
                runtime.to_str().unwrap(),
                "--cc",
                clang.to_str().unwrap(),
            ],
        ))
        .unwrap()["result"]
            .take();
        let tests = output["tests"].as_array().unwrap();
        assert_eq!(tests.len(), 3);
        tests
            .iter()
            .filter(|row| row["source"] == "executed")
            .map(|row| row["definition"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>()
    };
    assert_eq!(
        executed(),
        [
            "local/app@1/main/from_base",
            "local/app@1/main/from_constant",
            "local/app@1/main/independent"
        ]
    );

    let edited = source.replace("7u64 }", "8u64 }");
    std::fs::write(&file, &edited).unwrap();
    assert_eq!(executed(), ["local/app@1/main/from_base"]);
    std::fs::write(&file, edited.replace("= 11u64", "= 12u64")).unwrap();
    assert_eq!(executed(), ["local/app@1/main/from_constant"]);

    let manifest_app = dir.path().join("manifest-app");
    std::fs::create_dir(&manifest_app).unwrap();
    std::fs::write(
        manifest_app.join("hirsel.hcfg"),
        r#"pkg_v1.Package(
    name: "local/counter",
    version: "2.0.0",
    min_hirsel: "0.4.4",
    charge: ChargeV1,
    sources: [("app.hirsel", "counter")],
    dependencies: [],
    program: Some(Program(module: Some("counter"))),
    tests: Some(Tests(sources: [("laws.hirsel", "counter")], root_limit: Some(1048576), grants: [], runs: [])),
)
"#,
    )
    .unwrap();
    std::fs::write(
        manifest_app.join("app.hirsel"),
        r#"
pub fn main() -> Result[(), Exit] { Ok(()) }
pub fn count() -> u64 { start() + 1u64 }
fn start() -> u64 { 4u64 }
pub fn spare() -> u64 { 0u64 }
"#,
    )
    .unwrap();
    std::fs::write(
        manifest_app.join("laws.hirsel"),
        r#"
@test fn counts() -> Result[(), ()] { if count() == 5u64 { Ok(()) } else { Error(()) } }
@test fn independent() -> Result[(), ()] { Ok(()) }
"#,
    )
    .unwrap();
    let inspect = |args| command("inspect", &manifest_app, args);
    let interface: serde_json::Value = serde_json::from_str::<serde_json::Value>(&inspect(&[
        "--interface",
        "--json",
    ]))
    .unwrap()["result"]
        .clone();
    assert_eq!(
        interface,
        serde_json::json!({
            "version": 1,
            "package": {"name": "local/counter", "version": "2"},
            "modules": [{"path": ["counter"], "extends_core": false, "items": [
                {"definition": "local/counter@2/counter/main", "name": "main", "kind": "function", "signature": "pub fn main() -> Result[(), Exit]"},
                {"definition": "local/counter@2/counter/count", "name": "count", "kind": "function", "signature": "pub fn count() -> u64"},
                {"definition": "local/counter@2/counter/spare", "name": "spare", "kind": "function", "signature": "pub fn spare() -> u64"}
            ]}],
        })
    );
    assert_eq!(inspect(&["--unused"]), "local/counter@2/counter/spare\n");
}

#[test]
fn run_tape_replays_granted_terminal_bits() {
    use crate::terminal_fixture;
    use std::process::Stdio;

    let dir = tempfile::tempdir().unwrap();
    let bits = dir.path().join("bits");
    let tape = dir.path().join("terminals.tape");
    let product = terminal_fixture::product(dir.path());
    let entry = DefPath::from_full("app@1/main/main").unwrap();
    let mut options = terminal_fixture::options(Backend::Cranelift, dir.path());
    options.runtime = env_record_runtime();
    options.recording = true;
    let record = product.build(&entry, &options).unwrap();
    let (_master, slave) = hirsel_driver_fixtures::pty();
    let output = Command::new(&record.executable)
        .env("HIRSEL_RECORD", &tape)
        .stdin(Stdio::from(slave.try_clone().unwrap()))
        .stdout(Stdio::from(slave))
        .stderr(Stdio::piped())
        .output()
        .unwrap();
    assert!(output.status.success(), "{:?}", output.stderr);
    assert_eq!(std::fs::read(&bits).unwrap(), [1, 1, 0]);
    std::fs::remove_file(&bits).unwrap();

    options.grant_mask = 0;
    options.directories.clear();
    options.replay = Some(crate::ReplayPlan {
        path: tape.to_str().unwrap().into(),
        diagnose: false,
    });
    let replay = product.build(&entry, &options).unwrap();
    let output = Command::new(replay.executable)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .unwrap();
    assert!(output.status.success(), "{:?}", output.stderr);
    assert!(!bits.exists());
}
