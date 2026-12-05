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
        result.unwrap(stdout.write(out, "the recording holds only a digest of this line"))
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
        Some(&pinned),
    )
    .unwrap();
    assert!(status.success());
    assert_eq!(std::fs::read(pinned.join("stdout")).unwrap(), expected);
    std::fs::remove_file(image).unwrap();
    let tape_bytes = std::fs::read(&tape).unwrap();
    assert!(!tape_bytes.windows(expected.len()).any(|w| w == expected));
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
    assert_eq!(std::fs::read(tape).unwrap(), tape_bytes);
}
