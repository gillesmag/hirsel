#[test]
fn contained_calls_run_in_the_tasks_own_instance() {
    use std::process::Command;

    let law = PackageLaw::new();
    stage_wasm_laws(&law);
    let execution = ContainedExecution::new(&law);
    let trap = |x: &str| format!("contained trap: {x}");
    let expected: [(&str, Vec<String>); 12] = [
        (
            "loans",
            [
                "FW3 clock 52",
                "FW5 fill 4",
                "FW5 len 4",
                "FW5 marked 1",
                "FW5 sum 22",
                "FW5 empty 0",
                &trap("unreachable"),
                "FW5 kept",
                "FW11 nan32 2143289344",
                "FW11 div 9221120237041090560",
            ]
            .map(str::to_owned)
            .to_vec(),
        ),
        ("typed_loans", vec!["typed view 60006".into()]),
        (
            "settle",
            [
                "foreign pointer already held",
                "settle held kept",
                "settle cancelled",
                "settle cancel kept",
                "settle freed 0",
                "settle len 4",
                "settle marked 1",
            ]
            .map(str::to_owned)
            .to_vec(),
        ),
        (
            "area",
            vec![
                "contained loan area out of bounds".into(),
                "FW6 count 2".into(),
            ],
        ),
        (
            "traps",
            [
                "unreachable",
                "memory out of bounds",
                "table out of bounds",
                "indirect call to null",
                "bad signature",
                "integer overflow",
                "integer division by zero",
                "bad conversion to integer",
                "stack overflow",
                "exit 7",
            ]
            .into_iter()
            .flat_map(|x| [trap(x), "FW12 count 1".into()])
            .chain([trap("stack overflow"), "FW16 after".into()])
            .collect(),
        ),
        (
            "handles",
            vec![
                trap("unreachable"),
                "foreign instance discarded".into(),
                "foreign handle released".into(),
                "foreign instance discarded".into(),
                "FW13 count 1".into(),
                "foreign instance discarded".into(),
                "FW26 live 1".into(),
            ],
        ),
        (
            "tasks",
            [
                "FW14 one 123",
                "FW14 two 123",
                "FW25 one 0",
                "FW25 two 0",
                "FW31 dirty 171",
                "FW31 clean 10220",
            ]
            .map(str::to_owned)
            .to_vec(),
        ),
        (
            "boxes",
            [
                "FW15 two 2",
                "FW15 dropped 1",
                "FW15 freed 0",
                "x",
                "FW15 released 0",
            ]
            .map(str::to_owned)
            .to_vec(),
        ),
        (
            "steps",
            [
                "FW7 spin 1e9 out 1000",
                "FW7 spin 10 ok 10",
                "FW21 straight out 2",
                "FW21 straight_trap out 2",
                "FW21 straight 300 ok 2000",
                "FW23 fill 100 out 100",
                "FW23 fill 1e4 ok 171",
                "FW24 spin out 1000",
                "FW24 count 1",
                "foreign instance discarded",
            ]
            .map(str::to_owned)
            .to_vec(),
        ),
        (
            "slices",
            ["FW9 B", "FW9 A 100000000"].map(str::to_owned).to_vec(),
        ),
        (
            "bytes",
            [
                "FW10 big+1 0",
                "FW10 one 2",
                "capacity 131072",
                "FW10 count 1",
                "FW10 child 2",
            ]
            .map(str::to_owned)
            .to_vec(),
        ),
        (
            "bisect",
            ["FW7 least 5627", "FW8 least 2"]
                .map(str::to_owned)
                .to_vec(),
        ),
    ];
    let fw22 = |line: &str| {
        let n: u64 = line
            .strip_prefix("FW22 least ")
            .and_then(|n| n.parse().ok())
            .unwrap_or(0);
        let least = 2 * 800_013u64.div_ceil(16);
        (least..=least + 1_030).contains(&n)
    };
    for &engine in ContainedExecution::engines() {
        let build_image = |workers: &str| {
            let image = law.path(&format!("image-{engine}-{workers}"));
            let workers_arg = format!("build.workers={workers}");
            let request = [
                "build",
                "wasm_laws",
                "--entry",
                "hirsel.ai/wasm_laws@1/run/main",
                "--backend",
                engine,
                "--target",
                execution.target,
                "--libraries",
                law.libraries.to_str().unwrap(),
                "--store",
                law.path("build").to_str().unwrap(),
                "--package-store",
                law.path("packages").to_str().unwrap(),
                "-o",
                image.to_str().unwrap(),
                "--grant",
                "Foreign=hirsel.ai/wasm_laws@1/laws/Box",
                "--grant",
                "Tasks",
                "--grant",
                "Stdout",
                "--set",
                "build.root_limit=268435456",
                "--set",
                &workers_arg,
            ]
            .into_iter()
            .chain(execution.link_args(&execution.runtime))
            .map(str::to_owned)
            .collect::<Vec<_>>();
            let (status, output, error) =
                hirsel_native_fixtures::process::tape_request(&request, law.dir.path());
            assert_eq!(status, Some(0), "{engine}: build\n{output}\n{error}");
            image
        };
        let image = build_image("1");
        let image_two = build_image("2");
        let run = |mode: &str, binary: &Path| {
            let command = execution.runner.command(binary).unwrap();
            Command::new("timeout")
                .arg("120s")
                .arg(command.get_program())
                .args(command.get_args())
                .arg(mode)
                .current_dir(law.dir.path())
                .output()
                .unwrap()
        };
        for (bytes, expected) in [(4096, "contained trap: stack overflow"), (1048576, "ok")] {
            let out = execution
                .runner
                .command(&image)
                .unwrap()
                .arg(format!("--hirsel-set=host.foreign.wasm_stack={bytes}"))
                .arg("stack")
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "{engine}: {}",
                String::from_utf8_lossy(&out.stderr)
            );
            assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), expected);
        }
        for (mode, lines) in &expected {
            let runs = if *mode == "bisect" { 3 } else { 1 };
            for _ in 0..runs {
                let out = run(mode, &image);
                let stdout = String::from_utf8_lossy(&out.stdout);
                assert!(
                    out.status.success(),
                    "{engine} {mode}: {:?}\n{stdout}\n{}",
                    out.status,
                    String::from_utf8_lossy(&out.stderr)
                );
                let mut seen: Vec<&str> = stdout.lines().collect();
                if *mode == "bisect" {
                    assert!(seen.pop().is_some_and(fw22), "{engine} FW22: {stdout}");
                }
                assert_eq!(seen, *lines, "{engine} {mode}");
            }
        }
        let out = run("signals", &image_two);
        let stdout = String::from_utf8_lossy(&out.stdout);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert_eq!(
            out.status.code(),
            Some(101),
            "{engine} signals: {:?}\n{stderr}",
            out.status
        );
        assert!(
            stderr.starts_with("Stack at "),
            "{engine} signals: {stderr}"
        );
        assert!(
            !stdout.is_empty()
                && stdout
                    .lines()
                    .all(|line| line == trap("memory out of bounds")),
            "{engine} signals: {stdout}"
        );
    }
}

include!("host/linux/contained_rlimit.rs");

#[test]
#[ignore = "explicit native integration target"]
fn contained_tests_record_and_replay() {
    let law = PackageLaw::new();
    let fixture = law.libraries.join("programs/wasm_laws");
    stage_wasm_laws(&law);
    let manifest = std::fs::read_to_string(fixture.join("hirsel.hcfg")).unwrap();
    let (package, _) = manifest.split_once("    tests: Some(Tests(").unwrap();
    let package = package
        .replacen("sources: [", r#"sources: [("other.hirsel", "other"), "#, 1)
        .replacen(
            "foreign: Some([",
            r#"foreign: Some([("other", Native(symbols: "hwo_", archives: [])), "#,
            1,
        );
    let manifest = format!(
        r#"{package}    tests: Some(Tests(
        sources: [], root_limit: Some(268435456), runs: [],
        grants: [Foreign("hirsel.ai/wasm_laws@1/laws/Box"), Foreign("hirsel.ai/wasm_laws@1/laws/Other"), Tasks, Stdout],
    )),
)
"#
    );
    law.write("wasm_laws/hirsel.hcfg", manifest);
    law.write(
        "wasm_laws/other.hirsel",
        "pub fn poke(f: Foreign[laws.Other]) -> i32\n",
    );
    law.write(
        "wasm_laws/laws.hirsel",
        format!(
            "{}\npub opaque type Other {{}}\n",
            std::fs::read_to_string(fixture.join("laws.hirsel")).unwrap(),
        ),
    );
    law.write("wasm_laws/main.hirsel", CONTAINED_REPLAY);
    let execution = ContainedExecution::new(&law);
    let record = match &execution.runner {
        hirsel_test_runner::test_run::Runner::Native => env_record_runtime(),
        hirsel_test_runner::test_run::Runner::Qemu { .. } => {
            PathBuf::from(std::env::var_os("HIRSEL_CONTAINED_RECORD_RUNTIME").unwrap())
        }
    };
    let test = |args: &[&str]| {
        let runtime = if args.contains(&"--replay") {
            &record
        } else {
            &execution.runtime
        };
        let mut argv = [
            "test",
            "wasm_laws",
            "--json",
            "--target",
            execution.target,
            "--libraries",
            law.libraries.to_str().unwrap(),
            "--store",
            law.path("store").to_str().unwrap(),
            "--package-store",
            law.path("packages").to_str().unwrap(),
            "--grant",
            "Foreign=hirsel.ai/wasm_laws@1/laws/Other",
            "--set",
            "build.workers=2",
        ]
        .into_iter()
        .chain(execution.link_args(runtime))
        .map(str::to_owned)
        .collect::<Vec<_>>();
        if let hirsel_test_runner::test_run::Runner::Qemu { emulator, sysroot } = &execution.runner
        {
            argv.extend(
                [
                    "--emulator",
                    emulator.to_str().unwrap(),
                    "--sysroot",
                    sysroot.to_str().unwrap(),
                ]
                .map(str::to_owned),
            );
        }
        argv.extend(args.iter().map(|s| (*s).to_owned()));
        let command = hirsel_native_fixtures::process::tape_request_command(&argv, law.dir.path());
        hirsel_native_fixtures::process::tape_request_output(command)
    };
    let replay = ["--replay", "--expect-verdict", "Sealed"];
    let engine = ContainedExecution::engines()[0];
    let (code, out, err) = test(&[
        "--backend",
        engine,
        "--exact",
        "hirsel.ai/wasm_laws@1/main/fw17_contained_replays",
    ]);
    assert_eq!(code, Some(0), "unreplayed: {out}\n{err}");
    assert!(
        !err.lines().any(|line| line.starts_with("foreign: ")),
        "{err}"
    );
    for (engine, name) in ContainedExecution::engines()
        .iter()
        .flat_map(|&e| ["fw17_contained_replays", "fw27_overflow_replays"].map(|n| (e, n)))
    {
        for _ in 0..2 {
            let exact = format!("hirsel.ai/wasm_laws@1/main/{name}");
            let (code, out, err) =
                test(&[&replay[..], &["--backend", engine, "--exact", &exact]].concat());
            assert_eq!(code, Some(0), "{engine} {name}: {out}\n{err}");
            let report = serde_json::from_str::<serde_json::Value>(&out).unwrap()["result"].take();
            let tests = report["tests"].as_array().unwrap();
            assert_eq!(tests.len(), 1, "{report}");
            assert_eq!(
                (&tests[0]["source"], &tests[0]["passed"]),
                (&"executed".into(), &true.into()),
                "{report}"
            );
        }
    }
    let (code, out, err) = test(
        &[
            &replay[..],
            &[
                "--backend",
                engine,
                "--exact",
                "hirsel.ai/wasm_laws@1/main/fl7_both",
            ],
        ]
        .concat(),
    );
    assert_eq!(code, Some(1), "{out}\n{err}");
    assert!(out.contains("refused: FFI-8: a recording build cannot reach foreign code: hirsel.ai/wasm_laws@1/main/fl7_both reaches hirsel.ai/wasm_laws@1/other/poke"), "{out}\n{err}");
}

const CONTAINED_REPLAY: &str = r#"
fn say(out: Stdout, text: String) waits {
    result.unwrap(stdout.write(out, text))
    result.unwrap(stdout.write(out, "\n"))
}

fn trapped[R](take outcome: Result[Result[R, Causes], Capacity]) -> bool {
    match take outcome {
        Ok(Error(_)) => true,
        _ => false,
    }
}

@test
fn fw17_contained_replays(f: Foreign[laws.Box], out: Stdout) -> Result[(), ()] waits {
    let mut s = string.from("FW17 ")
    string.push(mut s, "\(native.spin(f, 1000))")
    let mut b: Bytes = list.with_capacity(4)
    list.fill(mut b, 4, 0)
    string.push_char(mut s, ' ')
    string.push(mut s, "\(native.fill(f, mut b))")
    let grown = match (bound bytes 1048576 {
        native.grow(f, 1)
    }) {
        Ok(old) => old,
        Error(_) => return Error(()),
    }
    if grown < 0 {
        return Error(())
    }
    if !trapped(isolate(fn() -> i32 {
        native.trap(f, 7)
    })) {
        return Error(())
    }
    say(out, s)
    Ok(())
}

fn printer(take out: Stdout) -> u64 waits {
    say(out, "FW27 beside")
    0
}

@test
fn fw27_overflow_replays(f: Foreign[laws.Box], tasks: Tasks, out: Stdout) -> Result[(), ()] waits {
    let child = task.spawn(tasks, bytes 1048576, out, printer)
    let overflowed = match (bound steps 1000000000 {
        trapped(isolate(fn() -> u32 {
            native.recurse(f, 10000000)
        }))
    }) {
        Ok(t) => t,
        Error(_) => false,
    }
    let _ = task.join(take child)
    if overflowed { Ok(()) } else { Error(()) }
}

@test
fn fl7_both(f: Foreign[laws.Box], g: Foreign[laws.Other]) -> Result[(), ()] {
    let _ = native.count(f)
    let _ = other.poke(g)
    Ok(())
}
"#;

#[test]
fn contained_recipes_pin_their_module() {
    use crate::code_store::{CodeStore, ObjectKind};
    use sha2::{Digest, Sha256};

    let fixture = |file: &str| {
        std::fs::read(
            PackageLaw::new()
                .libraries
                .join("programs/wasm_laws")
                .join(file),
        )
        .unwrap()
    };
    let original = fixture("box.wasm");
    let at = original.windows(4).position(|w| w == b"bump").unwrap() + 3;
    let mut changed = original.clone();
    changed[at] = b'q';
    let manifest = String::from_utf8(fixture("hirsel.hcfg")).unwrap();
    let pin = |bytes: &[u8]| ContentHash(Sha256::digest(bytes).into());
    for &engine in ContainedExecution::engines() {
        let law = PackageLaw::new();
        let execution = ContainedExecution::new(&law);
        let code = law.path("code-store");
        let store = CodeStore::new(&code);
        let build = |root: &str| {
            let request = [
                "build",
                "--recipe",
                root,
                "-o",
                "sealed-program",
                "--code-store",
                code.to_str().unwrap(),
                "--store",
                law.path("compiler-store").to_str().unwrap(),
                "--package-store",
                law.path("packages").to_str().unwrap(),
            ]
            .into_iter()
            .chain(execution.link_args(&execution.runtime))
            .map(str::to_owned)
            .collect::<Vec<_>>();
            let mut command =
                hirsel_native_fixtures::process::tape_request_command(&request, law.dir.path());
            command.env("XDG_CACHE_HOME", law.path("cache"));
            hirsel_native_fixtures::process::tape_request_output(command)
        };
        let mut runs = Vec::new();
        for module in [&original, &changed] {
            stage_wasm_laws(&law);
            law.write("wasm_laws/box.wasm", module);
            law.write(
                "wasm_laws/hirsel.hcfg",
                manifest.replace(&pin(&original).to_string(), &pin(module).to_string()),
            );
            law.write("wasm_laws/main.hirsel", CONTAINED_RECIPE);
            let root = PackageLaw::pass(law.run(&[
                "build",
                "--emit",
                "recipe",
                "wasm_laws",
                "--backend",
                engine,
                "--target",
                execution.target,
                "--grant",
                "Foreign=hirsel.ai/wasm_laws@1/laws/Box",
                "--grant",
                "Stdout",
            ]))
            .trim()
            .to_owned();
            std::fs::remove_dir_all(law.path("wasm_laws")).unwrap();
            PackageLaw::pass(build(&root));
            let run = execution
                .runner
                .command(&law.path("sealed-program"))
                .unwrap()
                .output()
                .unwrap();
            assert!(run.status.success(), "{engine}: {run:?}");
            assert_eq!(run.stdout.len(), 64, "{engine}: two revisions");
            runs.push((root, run.stdout));
        }
        let [(first, a), (_, b)] = &runs[..] else {
            unreachable!()
        };
        assert_ne!(a[..32], b[..32], "{engine}: the pin is in caller's address");
        assert_eq!(a[32..], b[32..], "{engine}: plain reaches no module");
        std::fs::remove_file(store.path(ObjectKind::ForeignArchive, pin(&original))).unwrap();
        let (status, _, error) = build(first);
        assert_eq!(status, Some(2), "{engine}: {error}");
        assert!(
            error.contains(&format!("Missing({})", pin(&original))),
            "{engine}: {error}"
        );
    }
}

const CONTAINED_RECIPE: &str = "\
fn caller(f: Foreign[laws.Box]) -> u64 { native.count(f) }
fn plain() -> u64 { 9 }
fn put[F](out: Stdout, s: StaticFn[F]) -> bool waits {
    let Some(r) = code.revision(s) else { return false };
    result.unwrap(stdout.write_bytes(out, r));
    true
}
pub fn main(f: Foreign[laws.Box], out: Stdout) -> Result[(), Exit] waits {
    if put(out, code.describe(caller)) && put(out, code.describe(plain)) && plain() == 9 && caller(f) == 1 {
        Ok(())
    } else {
        Error(Exit(status: 2u8))
    }
}
";
