use super::*;

#[test]
fn recipe_ignores_manifest_workers_and_refuses_explicit_workers() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let libraries = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../core")
        .canonicalize()
        .unwrap();
    std::fs::write(
        root.join("main.hirsel"),
        "pub fn main() -> Result[(), Exit] { Ok(()) }\n",
    )
    .unwrap();
    let manifest = |workers: &str| {
        std::fs::write(
            root.join("hirsel.hcfg"),
            format!(
                r#"pkg_v1.Package(
                    name: "local/worker_probe",
                    version: "1.0.0",
                    min_hirsel: "0.5.0",
                    charge: ChargeV1,
                    sources: [("main.hirsel", "main")],
                    dependencies: [],
                    {workers}
                )"#
            ),
        )
        .unwrap();
    };
    let build = |extra: &[&str]| {
        Command::new(hirsel_bin())
            .current_dir(&root)
            .env("HIRSEL_NO_RESIDENT", "1")
            .env("XDG_CONFIG_HOME", root.join("config"))
            .env("XDG_RUNTIME_DIR", root.join("run"))
            .args([
                "build",
                ".",
                "--emit",
                "recipe",
                "--code-store",
                "code",
                "--json",
            ])
            .arg("--libraries")
            .arg(&libraries)
            .args(extra)
            .output()
            .unwrap()
    };
    let recipe = || {
        let output = build(&[]);
        assert!(output.status.success(), "{output:?}");
        let report: Value = serde_json::from_slice(&output.stdout).unwrap();
        let hash = report["result"]["recipe"].as_str().unwrap();
        assert_eq!(hash.len(), 64, "{report}");
        hash.to_owned()
    };
    manifest("");
    let expected = recipe();
    manifest("build: Some(Build(workers: Some(2))),");
    assert_eq!(recipe(), expected);
    let refused = build(&["--set", "build.workers=2"]);
    assert_eq!(refused.status.code(), Some(2), "{refused:?}");
    assert!(
        format!("{}{}", stdout(&refused), stderr(&refused))
            .contains("build.workers is unavailable for recipes"),
        "{refused:?}"
    );
}

#[test]
fn native_instance_budget_applies_again_on_the_warm_store() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let workspace = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let libraries = workspace.join("core").canonicalize().unwrap();
    let runtime = workspace
        .join(std::env::var_os("HIRSEL_CORE_RT_ARCHIVE").unwrap())
        .canonicalize()
        .unwrap();
    std::fs::write(
        root.join("main.hirsel"),
        "fn status() -> u8 { 7u8 }\npub fn main() -> Result[(), Exit] { Error(Exit(status: status())) }\n",
    )
    .unwrap();
    let run = |args: &[&str], limit| {
        Command::new(hirsel_bin())
            .current_dir(&root)
            .env("HIRSEL_NO_RESIDENT", "1")
            .env("XDG_CONFIG_HOME", root.join("config"))
            .env("XDG_RUNTIME_DIR", root.join("run"))
            .args(args)
            .arg("--libraries")
            .arg(&libraries)
            .arg("--set")
            .arg(format!("build.native.instance_limit={limit}"))
            .output()
            .unwrap()
    };
    let build = [
        "build",
        ".",
        "--json",
        "--runtime",
        runtime.to_str().unwrap(),
    ];
    for (limit, expected) in [(1, 2), (64, 0), (1, 2)] {
        let output = run(&build, limit);
        assert_eq!(output.status.code(), Some(expected), "{}", stdout(&output));
        if expected == 2 {
            let report: Value = serde_json::from_slice(&output.stdout).unwrap();
            let [diagnostic] = report["diagnostics"].as_array().unwrap().as_slice() else {
                panic!("{report}");
            };
            assert_eq!(diagnostic["kind"], "resource", "{report}");
            let message = diagnostic["message"].as_str().unwrap();
            assert!(message.contains("past the limit of 1"), "{message}");
            assert!(message.contains("build.native.instance_limit"), "{message}");
            // `main` then `status`: the second instance passes the limit of 1,
            // which the setting chose, on the cold and the warm store alike.
            assert_eq!(
                diagnostic["repair"],
                serde_json::json!({
                    "kind": "budget_exceeded",
                    "knob": "build.native.instance_limit",
                    "amount": 2,
                    "limit": 1,
                    "unit": "instances",
                }),
                "{report}"
            );
        } else {
            let program = Command::new(root.join("program")).output().unwrap();
            assert_eq!(program.status.code(), Some(7));
        }
    }
    let bundle = ["debug", "bundle", ".", "--out", "selected.hirsel-debug"];
    let refused = run(&bundle, 1);
    assert_eq!(refused.status.code(), Some(2), "{refused:?}");
    assert!(
        stderr(&refused).contains("past the limit of 1"),
        "{refused:?}"
    );
    assert!(!root.join("selected.hirsel-debug").exists());
    let accepted = run(&bundle, 64);
    assert!(accepted.status.success(), "{accepted:?}");
    assert!(root.join("selected.hirsel-debug").is_file());
}

#[test]
fn forced_checker_panics_report_the_phase_and_request() {
    let dir = tempfile::tempdir().unwrap();
    for (number, phase) in ["parse", "resolve", "front", "ir"].into_iter().enumerate() {
        std::fs::write(
            dir.path().join("main.hirsel"),
            format!("pub fn main() {{}}\npub fn helper() -> u64 {{ {number}u64 }}\n"),
        )
        .unwrap();
        let output = Command::new(hirsel_bin())
            .current_dir(dir.path())
            .args(["check", "."])
            .env("HIRSEL_NO_RESIDENT", "1")
            .env("HIRSEL_JOBS", "2")
            .env("HIRSEL_DEBUG_FORCE_ICE", phase)
            .output()
            .unwrap();
        let message = stderr(&output);
        assert_eq!(output.status.code(), Some(101), "{phase}: {message}");
        assert!(
            message.contains("internal compiler error during `hirsel check`"),
            "{message}"
        );
        assert!(
            message.lines().any(|line| {
                line == format!("  {phase}") || line.starts_with(&format!("  {phase}: "))
            }),
            "{message}"
        );
        assert!(
            message.contains(&format!("forced compiler panic at {phase}")),
            "{message}"
        );
    }
}

#[test]
fn build_refuses_an_unreached_ill_typed_definition_as_check_does() {
    // Bug: `main` never reaches `f`, so the build walked past its LANG-11 refusal,
    // reported `accepted: true` and delivered an executable that `check` refuses.
    // docs/spec/cli.md: build exits as check does, and `accepted` covers every
    // checked definition. `true` is at line 2, column 21.
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    std::fs::write(
        root.join("main.hirsel"),
        "pub fn main() -> Result[(), Exit] { Ok(()) }\npub fn f() -> u64 { true }\n",
    )
    .unwrap();
    for (action, code) in [("check", "check_refused"), ("build", "build_refused")] {
        let output = Command::new(hirsel_bin())
            .current_dir(&root)
            .env("XDG_RUNTIME_DIR", root.join("run"))
            .env("XDG_CACHE_HOME", root.join("cache"))
            .args([action, ".", "--json"])
            .output()
            .unwrap();
        assert_eq!(
            output.status.code(),
            Some(1),
            "{action}: {}",
            stderr(&output)
        );
        let document: Value = serde_json::from_slice(&output.stdout).unwrap();
        let result = &document["result"];
        assert_eq!(document["error"]["code"], code, "{action}");
        assert_eq!(result["accepted"], false, "{action}");
        assert_eq!(result["native"], Value::Null, "{action}");
        let [refusal] = document["diagnostics"].as_array().unwrap().as_slice() else {
            panic!("{action}: {document}")
        };
        assert_eq!(refusal["kind"], "refusal", "{action}");
        assert_eq!(refusal["rule"], "LANG-11", "{action}");
        assert_eq!(
            refusal["explain"]["command"], "hirsel explain LANG-11 --shape 'bool | u64'",
            "{action}"
        );
        let spec_url = refusal["explain"]["spec_url"].as_str().unwrap();
        assert!(
            spec_url.starts_with("https://github.com/hirsel-lang/hirsel/blob/")
                && spec_url.ends_with("/docs/spec/language.md#lang-11-typing-is-local"),
            "{action}: {spec_url}"
        );
        assert_eq!(
            document["next"],
            serde_json::json!([{
                "kind": "explain",
                "rule": "LANG-11",
                "argv": ["hirsel", "explain", "LANG-11", "--shape", "bool | u64"],
            }]),
            "{action}"
        );
        let site = &refusal["primary"];
        assert_eq!((&site["line"], &site["column"]), (&2.into(), &21.into()));
    }

    // A clean check leaves `next` empty.
    let clean_dir = root.join("clean");
    std::fs::create_dir(&clean_dir).unwrap();
    std::fs::write(
        clean_dir.join("main.hirsel"),
        "pub fn main() -> Result[(), Exit] { Ok(()) }\n",
    )
    .unwrap();
    let clean = Command::new(hirsel_bin())
        .current_dir(&clean_dir)
        .env("XDG_RUNTIME_DIR", root.join("run"))
        .env("XDG_CACHE_HOME", root.join("cache"))
        .args(["check", ".", "--json"])
        .output()
        .unwrap();
    assert!(
        clean.status.success(),
        "stdout: {}\nstderr: {}",
        stdout(&clean),
        stderr(&clean)
    );
    let clean_doc: Value = serde_json::from_slice(&clean.stdout).unwrap();
    assert_eq!(clean_doc["result"]["accepted"], true);
    assert_eq!(clean_doc["next"], serde_json::json!([]));
}

#[test]
fn first_day_errors_name_the_correction() {
    // Missing deployment input was masked by a failed context lookup. Misspelled
    // commands sent users to generic help and appended a machine outcome.
    let dir = tempfile::tempdir().unwrap();
    let cases: &[(&[&str], &str, &str)] = &[
        (
            &["deploy"],
            "manifest",
            "deploy requires hirsel.hcfg in the selected directory. See https://github.com/hirsel-lang/hirsel/blob/main/docs/FIRST-DAY.md#deploy-a-place",
        ),
        (
            &["deply"],
            "arguments",
            "unknown command `deply`. Did you mean `hirsel deploy`?",
        ),
        (
            &["sdk", "tx"],
            "arguments",
            "unknown command `sdk tx`. Did you mean `hirsel sdk ts`?",
        ),
        (
            &["help", "toolchain", "lst"],
            "arguments",
            "unknown command `toolchain lst`. Did you mean `hirsel toolchain list`?",
        ),
    ];
    let mut failures = Vec::new();
    for &(args, field, detail) in cases {
        let run = |args: &[&str]| {
            Command::new(hirsel_bin())
                .current_dir(dir.path())
                .env("XDG_CONFIG_HOME", dir.path().join("config"))
                .args(args)
                .output()
                .unwrap()
        };
        let human = run(args);
        let expected = format!("hirsel: invalid_input: {detail}\n");
        if human.status.code() != Some(2) || stderr(&human) != expected {
            failures.push(format!("{args:?}: {}\n{}", human.status, stderr(&human)));
        }

        let machine = run(&[args, &["--json"]].concat());
        let reply: Value = serde_json::from_slice(&machine.stdout).unwrap();
        if machine.status.code() != Some(2)
            || reply["outcome"]["effect"] != "none"
            || reply["error"]["code"] != "invalid_input"
            || reply["error"]["field"] != field
            || reply["error"]["message"] != detail
        {
            failures.push(format!("{args:?} --json: {}\n{reply}", machine.status));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn terminal_diagnostics_show_primary_and_causal_source_excerpts() {
    let dir = tempfile::tempdir().unwrap();
    let source = "fn port(value: u16) -> u16 { value }\nfn wrong() -> u16 {\n\tlet _ = \"é\"; port(true)\n}\n";
    std::fs::write(dir.path().join("main.hirsel"), source).unwrap();
    let check = |args: &[&str]| {
        Command::new(hirsel_bin())
            .current_dir(dir.path())
            .env("HIRSEL_NO_RESIDENT", "1")
            .args(["check", "--store", "store"])
            .args(args)
            .output()
            .unwrap()
    };
    let terminal = check(&[]);
    let text = stderr(&terminal);
    assert_eq!(terminal.status.code(), Some(1), "{text}");
    assert!(text.contains("3 |     let _ = \"é\"; port(true)"), "{text}");
    assert!(
        text.contains(&format!("    | {}^~~~", " ".repeat(22))),
        "{text}"
    );
    assert!(text.contains("declared here:"), "{text}");
    assert!(
        text.contains("1 | fn port(value: u16) -> u16 { value }"),
        "{text}"
    );
    assert!(text.contains("  declared: bool\n  required: u16"), "{text}");

    let machine = check(&["--json"]);
    assert_eq!(machine.status.code(), Some(1));
    let envelope: Value = serde_json::from_slice(&machine.stdout).unwrap();
    let diagnostic = envelope["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .find(|diagnostic| diagnostic["rule"] == "LANG-11")
        .unwrap();
    assert_eq!(diagnostic["primary"]["line"], 3);
    assert_eq!(diagnostic["secondary"][0]["role"], "declared_here");
    assert_eq!(diagnostic["secondary"][0]["site"]["line"], 1);
    assert_eq!(diagnostic["declared"], "bool");
    assert_eq!(diagnostic["required"], "u16");
}

#[test]
fn opt_goal_compute_release_refuses_before_writing_an_output() {
    let dir = tempfile::tempdir().unwrap();
    for args in [
        vec!["build", "--emit", "wasm"],
        vec!["build", "--target", "wasm32"],
        vec!["sdk", "ts", "--target", "wasm32-unknown-unknown"],
    ] {
        let output = Command::new(hirsel_bin())
            .current_dir(dir.path())
            .args(args)
            .args(["--release", "-o", "result"])
            .output()
            .unwrap();
        assert!(!output.status.success());
        assert!(
            stderr(&output).contains("omit for the default speed goal or use --opt-goal size"),
            "{output:?}"
        );
        assert!(!dir.path().join("result").exists());
    }
}

#[test]
fn opt_goal_builds_runnable_native_executables_independently_of_release() {
    let dir = tempfile::tempdir().unwrap();
    let workspace = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let libraries = workspace.join("core").canonicalize().unwrap();
    let runtime = workspace
        .join(std::env::var_os("HIRSEL_CORE_RT_ARCHIVE").unwrap())
        .canonicalize()
        .unwrap();
    std::fs::write(
        dir.path().join("main.hirsel"),
        "pub fn main() -> Result[(), Exit] { Error(Exit(status: 7u8)) }\n",
    )
    .unwrap();
    let build = |args: &[&str]| {
        Command::new(hirsel_bin())
            .current_dir(dir.path())
            .env("HIRSEL_NO_RESIDENT", "1")
            .env("XDG_CONFIG_HOME", dir.path().join("config"))
            .args([
                "build",
                ".",
                "--no-debug-bundle",
                "-o",
                "result",
                "--runtime",
            ])
            .arg(&runtime)
            .arg("--libraries")
            .arg(&libraries)
            .args(args)
            .output()
            .unwrap()
    };
    for goal in ["speed", "size"] {
        let shown = build(&["--show-settings", "--opt-goal", goal]);
        assert!(shown.status.success(), "{shown:?}");
        let settings: Value = serde_json::from_slice(&shown.stdout).unwrap();
        assert_eq!(settings["engines"], serde_json::json!(["llvm"]));
        assert_eq!(settings["codegen"], goal);
        assert_eq!(settings["profile"], "development");
        assert!(settings["settings"]["root_bytes"].is_null());
        let missing = build(&["--release", "--opt-goal", goal]);
        assert!(
            stderr(&missing).contains("required for release builds"),
            "{missing:?}"
        );
        for backend in ["llvm", "cranelift"] {
            for release in [false, true] {
                let mut args = vec!["--backend", backend, "--opt-goal", goal];
                if release {
                    args.extend(["--release", "--set", "build.root_limit=67108864"]);
                }
                let built = build(&args);
                assert!(built.status.success(), "{args:?} {built:?}");
                assert_eq!(
                    Command::new(dir.path().join("result"))
                        .status()
                        .unwrap()
                        .code(),
                    Some(7)
                );
            }
        }
    }
    for (args, reason) in [
        (
            vec!["--opt-goal", "dev"],
            "--opt-goal expects speed or size",
        ),
        (
            vec!["--opt-goal", "speed", "--opt-goal", "size"],
            "duplicate option",
        ),
        (
            vec!["--opt-goal", "size", "--emit", "recipe"],
            "--opt-goal is unavailable for --emit recipe",
        ),
    ] {
        let refused = build(&args);
        assert_eq!(refused.status.code(), Some(2), "{refused:?}");
        assert!(stderr(&refused).contains(reason), "{refused:?}");
    }
}

fn save(path: &Path, text: impl AsRef<[u8]>) {
    let tmp = path.with_extension("saving");
    std::fs::write(&tmp, text).unwrap();
    std::fs::rename(tmp, path).unwrap();
}

#[test]
fn check_watch_replaces_the_discovered_source_graph_and_ignores_trivia() {
    use std::{
        fs,
        io::{BufRead, BufReader},
        process::{Child, Stdio},
        sync::mpsc,
        time::Duration,
    };

    struct Session(Child);
    impl Drop for Session {
        fn drop(&mut self) {
            if self.0.try_wait().unwrap().is_none() {
                // SAFETY: this live child is the watch supervisor the test started.
                unsafe { libc::kill(self.0.id() as libc::pid_t, libc::SIGTERM) };
                let _ = self.0.wait();
            }
        }
    }

    fn manifest(source: &str) -> String {
        format!(
            r#"pkg_v1.Package(name: "local/app", version: "1.0.0", min_hirsel: "0.4.4",
            charge: ChargeV1, sources: [("{source}", "main")], dependencies: [])"#
        )
    }
    let dir = tempfile::tempdir().unwrap();
    let package = dir.path();
    let config = package.join("hirsel.hcfg");
    let old = package.join("old.hirsel");
    let new = package.join("new.hirsel");
    let refused = "pub fn example() -> u64 { true }\n";
    let accepted = "pub fn example() -> u64 { 7u64 }\n";
    fs::write(&config, manifest("old.hirsel")).unwrap();
    fs::write(&old, refused).unwrap();
    fs::write(&new, accepted).unwrap();

    let mut watch = Session(
        Command::new(hirsel_bin())
            .current_dir(package)
            .env("HIRSEL_NO_RESIDENT", "1")
            .env("HIRSEL_JOBS", "2")
            .args(["--json", "check", "--watch"])
            .stdout(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let stdout = watch.0.stdout.take().unwrap();
    let (send, receive) = mpsc::channel();
    let reader = std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines() {
            if send.send(line.unwrap()).is_err() {
                break;
            }
        }
    });
    let outcome = || {
        let line = receive.recv_timeout(Duration::from_secs(30)).unwrap();
        serde_json::from_str::<Value>(&line).unwrap()
    };
    let initial = outcome();
    assert_eq!(initial["error"]["code"], "check_refused", "{initial}");
    save(&old, format!("{refused}// changed comment\n"));
    save(&new, format!("{accepted}// unselected file\n"));
    assert_eq!(
        receive.recv_timeout(Duration::from_millis(750)),
        Err(mpsc::RecvTimeoutError::Timeout)
    );

    save(&config, manifest("new.hirsel"));
    let updated = outcome();
    assert_eq!(updated["result"]["accepted"], true, "{updated}");
    save(&old, "pub fn removed() -> u64 { 9u64 }\n");
    assert_eq!(
        receive.recv_timeout(Duration::from_millis(750)),
        Err(mpsc::RecvTimeoutError::Timeout)
    );

    save(&new, refused);
    let next = outcome();
    assert_eq!(next["error"]["code"], "check_refused", "{next}");
    drop(watch);
    reader.join().unwrap();
}

#[test]
fn test_watch_runs_the_saved_revision_through_the_resident_compiler() {
    use std::{
        fs,
        io::{BufRead, BufReader},
        process::{Child, Stdio},
        sync::mpsc,
        time::Duration,
    };

    struct Session {
        watch: Child,
        socket_root: PathBuf,
    }
    impl Drop for Session {
        fn drop(&mut self) {
            if self.watch.try_wait().unwrap().is_none() {
                // SAFETY: this live child is the watch supervisor the test started.
                unsafe { libc::kill(self.watch.id() as libc::pid_t, libc::SIGTERM) };
                let _ = self.watch.wait();
            }
            let _ = Command::new(hirsel_bin())
                .env("XDG_RUNTIME_DIR", &self.socket_root)
                .args(["serve", "--stop"])
                .output();
        }
    }

    let dir = tempfile::tempdir().unwrap();
    let app = dir.path().join("app");
    let socket_root = dir.path().join("rt");
    fs::create_dir(&app).unwrap();
    let source = app.join("main.hirsel");
    fs::write(&source, "@test fn first() -> Result[(), ()] { Ok(()) }\n").unwrap();
    let mut watch = Session {
        watch: Command::new(hirsel_bin())
            .current_dir(&app)
            .env("HIRSEL_NO_RESIDENT", "0")
            .env("XDG_RUNTIME_DIR", &socket_root)
            .env("HIRSEL_JOBS", "2")
            .args([
                "test",
                "--watch",
                "--json",
                "--backend",
                "eval",
                "--set",
                "tests.root_limit=67108864",
            ])
            .stdout(Stdio::piped())
            .spawn()
            .unwrap(),
        socket_root,
    };
    let stdout = watch.watch.stdout.take().unwrap();
    let (send, receive) = mpsc::channel();
    let reader = std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines() {
            if send.send(line.unwrap()).is_err() {
                break;
            }
        }
    });
    let outcome = || {
        let line = receive.recv_timeout(Duration::from_secs(30)).unwrap();
        serde_json::from_str::<Value>(&line).unwrap()
    };
    let initial = outcome();
    assert_eq!(initial["exit"], 0, "{initial}");
    assert_eq!(
        initial["result"]["tests"][0]["definition"],
        "local/app@1/main/first"
    );
    assert!(
        fs::read_dir(watch.socket_root.join("hirsel"))
            .unwrap()
            .any(|entry| {
                entry
                    .unwrap()
                    .path()
                    .extension()
                    .is_some_and(|ext| ext == "sock")
            }),
        "the test used the resident compiler"
    );
    save(
        &source,
        "@test fn second() -> Result[(), ()] { Error(()) }\n",
    );
    let updated = outcome();
    assert_eq!(updated["exit"], 1, "{updated}");
    assert_eq!(
        updated["result"]["tests"][0]["definition"],
        "local/app@1/main/second"
    );
    assert!(
        !updated["result"]["tests"][0]["repro"]
            .as_str()
            .unwrap()
            .contains("--watch")
    );

    // The directory convention also discovers modules that did not exist at
    // startup, and deleting one removes its tests from the next run.
    let extra = app.join("extra.hirsel");
    save(&extra, "@test fn added() -> Result[(), ()] { Ok(()) }\n");
    let added = outcome();
    assert!(
        added["result"]["tests"]
            .as_array()
            .unwrap()
            .iter()
            .any(|test| test["definition"] == "local/app@1/extra/added"),
        "{added}"
    );
    fs::remove_file(extra).unwrap();
    let removed = outcome();
    assert_eq!(removed["result"]["tests"].as_array().unwrap().len(), 1);
    assert_eq!(
        removed["result"]["tests"][0]["definition"],
        "local/app@1/main/second"
    );
    drop(watch);
    reader.join().unwrap();
}
