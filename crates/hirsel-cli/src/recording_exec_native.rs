#[test]
fn exec_child_records_its_own_replayable_output() {
    use hirsel_pkg::package_content::archive_digest;
    use std::os::unix::fs::PermissionsExt;
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap();
    let scratch = tempfile::tempdir().unwrap();
    let work = scratch.path();
    let child = work.join("child");
    let parent = work.join("parent");
    let image = work.join("child-bin");
    let tape = work.join("child.tape");
    let export = work.join("export");
    for dir in [&parent, &child] {
        std::fs::create_dir(dir).unwrap();
    }
    let source = r#"pub fn main(out: Stdout) -> Result[(), Exit] {
        result.unwrap(stdout.write(out, "the recording holds only a digest "))
        result.unwrap(stdout.write(out, "of this line"))
        Ok(())
    }"#;
    let expected = b"the recording holds only a digest of this line";
    std::fs::write(child.join("main.hirsel"), source).unwrap();
    std::fs::write(parent.join("main.hirsel"), r#"
pub fn main(e: Exec) -> Result[(), Exit] waits {
    let launch = Launch(program: "child", args: list.new(), env: list.new(), dir: "work", path: "", io: Streams(stdin: Discard, stdout: Discard, stderr: Discard))
    let Spawned(proc, _, _, _) = result.unwrap(exec.spawn(e, launch))
    let mut child = take proc
    match result.unwrap(exec.wait(mut child, Never)) {
        Exited(0) => Ok(()),
        _ => Error(Exit(status: 1)),
    }
}"#).unwrap();

    let invoke = |command: &str, app: &Path, flags: &[&str]| {
        let llvm = PathBuf::from(std::env::var_os("LLVM_SYS_231_PREFIX").unwrap());
        let mut args = command
            .split_ascii_whitespace()
            .map(str::to_owned)
            .collect::<Vec<_>>();
        args.extend([
            app.display().to_string(),
            "--cc".into(),
            llvm.join("bin/clang").display().to_string(),
            "--libraries".into(),
            root.join("core").display().to_string(),
            "--source-core".into(),
            "--store".into(),
            work.join("cache").display().to_string(),
        ]);
        args.extend(flags.iter().map(|s| (*s).to_owned()));
        hirsel_native_fixtures::process::tape_request(&args, work)
    };
    let runtime = env_record_runtime();
    let (code, out, err) = invoke(
        "build",
        &child,
        &[
            "--runtime",
            runtime.to_str().unwrap(),
            "--set",
            "build.recording=true",
            "--grant",
            "Stdout",
            "-o",
            image.to_str().unwrap(),
        ],
    );
    assert_eq!(code, Some(0), "{out}{err}");
    let pin = hirsel_core_ids::hex::encode(&archive_digest(&std::fs::read(&image).unwrap()));
    let policy = work.join("exec.hcfg");
    std::fs::write(&policy, format!("exec_v1.Policy(profiles: [(\"child\", Profile(image: {image:?}, sha256: \"{pin}\", argv0: \"child\", args: [[]], env: [(\"HIRSEL_RECORD\", Fixed({tape:?}))], dirs: [(\"work\", {work:?})]))])")).unwrap();
    let plain = native_options(hirsel_compiler_id::IDENTITY, Backend::Cranelift, work)
        .runtime
        .canonicalize()
        .unwrap();
    let (code, out, err) = invoke(
        "run",
        &parent,
        &[
            "--runtime",
            plain.to_str().unwrap(),
            "--grant",
            &format!("Exec={} child", policy.display()),
        ],
    );
    assert_eq!(code, Some(0), "{out}{err}");
    let pinned = work.join("pinned-output");
    let status = crate::tape_cli::outputs::execute(
        Command::new(&image)
            .args(["--hirsel-replay-recording", "same"])
            .arg(&tape),
        Some(&hirsel_cli_args::ReplayExport {
            directory: pinned.clone(),
            limits: hirsel_core_ids::replay_output::Limits {
                bytes: expected.len() as u64,
                files: 1,
            },
        }),
    )
    .unwrap();
    assert!(status.success());
    assert_eq!(std::fs::read(pinned.join("stdout")).unwrap(), expected);
    {
        // An older image understands only the default handshake and can still seal.
        let legacy = || {
            let mut command = Command::new("/bin/sh");
            command.args([
                "-c",
                r#"exec python3 -c "$1" 3<&0 </dev/null"#,
                "legacy-capture",
                r#"import os
if os.environ.get("HIRSEL_CAPTURE_OUTPUTS_V1") == "1":
    flags = os.O_WRONLY | os.O_CREAT | os.O_EXCL
    with os.fdopen(os.open("stdout", flags, 0o600, dir_fd=3), "wb") as output:
        output.write(b"old")
    os.close(os.open("complete-v1", flags, 0o600, dir_fd=3))"#,
            ]);
            command
        };
        let directory = work.join("legacy-default");
        let mut export = hirsel_cli_args::ReplayExport {
            directory,
            limits: Default::default(),
        };
        assert!(
            crate::tape_cli::outputs::execute(&mut legacy(), Some(&export))
                .unwrap()
                .success()
        );
        assert_eq!(
            std::fs::read(export.directory.join("stdout")).unwrap(),
            b"old"
        );
        export.directory = work.join("legacy-custom");
        export.limits.bytes = 3;
        let error = crate::tape_cli::outputs::execute(&mut legacy(), Some(&export)).unwrap_err();
        assert!(
            error.to_string().contains("incomplete or unsupported"),
            "{error}"
        );
        assert!(!export.directory.exists());
    }
    std::fs::remove_file(&image).unwrap();
    let tape_bytes = std::fs::read(&tape).unwrap();
    let first = b"the recording holds only a digest ";
    assert!(!tape_bytes.windows(first.len()).any(|w| w == first));
    let export_file = work.join("raw-export.txt");
    let mut arguments = vec![
        "tape".into(),
        "inspect".into(),
        tape.display().to_string(),
        "--out".into(),
        export_file.display().to_string(),
    ];
    let (code, out, err) = hirsel_native_fixtures::process::tape_request(&arguments, work);
    assert_eq!(code, Some(2));
    // a6789f66: a refusal also prints its human summary, which names the missing field.
    assert!(err.contains("--include-credentials"), "{err}");
    assert_eq!(
        out,
        "tape inspect Invalid (effect none, exit 2)\nfield include-credentials\n"
    );
    assert!(!export_file.exists());
    arguments.push("--include-credentials".into());
    let (code, _, err) = hirsel_native_fixtures::process::tape_request(&arguments, work);
    assert_eq!(code, Some(0), "{err}");
    let records = std::fs::read_to_string(&export_file).unwrap();
    assert!(records.starts_with("format "));
    assert!(records.contains("root"));
    assert!(records.contains(&format!("op={}", hirsel_tape_format::op::STDOUT)));
    assert!(records.contains("END"));
    assert_eq!(
        std::fs::metadata(&export_file)
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o600
    );
    assert_ne!(
        hirsel_native_fixtures::process::tape_request(&arguments, work).0,
        Some(0)
    );
    assert_eq!(std::fs::read_to_string(&export_file).unwrap(), records);
    let replay = |extra: &[&str], path: &Path| {
        let mut flags = vec![
            "--runtime",
            runtime.to_str().unwrap(),
            "--tape",
            tape.to_str().unwrap(),
            "--outputs",
            path.to_str().unwrap(),
        ];
        flags.extend_from_slice(extra);
        invoke("tape replay", &child, &flags)
    };
    let (code, out, err) = replay(&[], &export);
    assert_eq!(code, Some(0), "{out}{err}");
    assert_eq!(std::fs::read(export.join("stdout")).unwrap(), expected);
    assert_eq!(
        std::fs::metadata(&export).unwrap().permissions().mode() & 0o077,
        0
    );
    assert_ne!(replay(&[], &export).0, Some(0));
    assert_eq!(std::fs::read(export.join("stdout")).unwrap(), expected);
    let bytes = expected.len().to_string();
    let exact = work.join("exact");
    let (code, out, err) = replay(
        &[
            "--outputs-max-bytes",
            &bytes,
            "--outputs-max-files",
            "1",
            "--json",
        ],
        &exact,
    );
    assert_eq!(code, Some(0), "{out}{err}");
    assert_eq!(std::fs::read(exact.join("stdout")).unwrap(), expected);
    let short = (expected.len() - 1).to_string();
    for (flag, value) in [
        ("--outputs-max-bytes", short.as_str()),
        ("--outputs-max-files", "0"),
    ] {
        let absent = work.join("over-limit");
        let (code, _, err) = replay(&[flag, value, "--telemetry"], &absent);
        assert_ne!(code, Some(0), "{err}");
        assert!(
            err.contains(&format!("output export exceeds {flag} ({value})")),
            "{err}"
        );
        assert!(!absent.exists());
    }
    let ordinary = invoke(
        "tape replay",
        &child,
        &[
            "--runtime",
            runtime.to_str().unwrap(),
            "--tape",
            tape.to_str().unwrap(),
        ],
    );
    assert_eq!(ordinary.0, Some(0), "{}{}", ordinary.1, ordinary.2);
    std::fs::write(
        child.join("main.hirsel"),
        source.replace("this line", "that line"),
    )
    .unwrap();
    let divergent = work.join("divergent");
    let (code, _, err) = replay(&["--diagnose"], &divergent);
    assert_eq!(code, Some(1), "{err}");
    assert!(
        err.contains("Diverged(Arg)") && !divergent.exists(),
        "{err}"
    );
    assert_eq!(std::fs::read(&tape).unwrap(), tape_bytes);

    // Record 65 MiB as 65 writes to the same file. The tape keeps delivery
    // digests and the replay supplies the bytes anew from the program.
    std::fs::write(
        child.join("main.hirsel"),
        r#"
pub fn main(out: Stdout) -> Result[(), Exit] {
    let mut chunk = string.new()
    string.push_fill(mut chunk, 'a', 1048576u64)
    for _ in 0u64 .. 65u64 {
        result.unwrap(stdout.write(out, chunk))
    }
    Ok(())
}
"#,
    )
    .unwrap();
    let (code, out, err) = invoke(
        "build",
        &child,
        &[
            "--runtime",
            runtime.to_str().unwrap(),
            "--set",
            "build.recording=true",
            "--grant",
            "Stdout",
            "-o",
            image.to_str().unwrap(),
        ],
    );
    assert_eq!(code, Some(0), "{out}{err}");
    let tape = work.join("large.tape");
    let status = Command::new(&image)
        .env("HIRSEL_RECORD", &tape)
        .stdout(std::process::Stdio::null())
        .status()
        .unwrap();
    assert!(status.success(), "{status}");
    let mut command = Command::new(&image);
    command
        .args(["--hirsel-replay-recording", "same"])
        .arg(&tape)
        .stdout(std::process::Stdio::null());
    let large = hirsel_cli_args::ReplayExport {
        directory: work.join("large"),
        limits: hirsel_core_ids::replay_output::Limits {
            bytes: 65 << 20,
            files: 1,
        },
    };
    assert!(
        crate::tape_cli::outputs::execute(&mut command, Some(&large))
            .unwrap()
            .success()
    );
    assert_eq!(
        std::fs::metadata(large.directory.join("stdout"))
            .unwrap()
            .len(),
        65 << 20
    );
}
