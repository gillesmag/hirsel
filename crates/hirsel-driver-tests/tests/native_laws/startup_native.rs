// CAP-4/PROG-3: setup refusals are process outcomes, before any program effect.
#[test]
fn entry_parameter_names_survive_disk_reuse() {
    let dir = tempfile::tempdir().unwrap();
    let source = "pub fn main(argv: Args, output: Stdout) -> Result[(), Exit] { Ok(()) }";
    for warm in [false, true] {
        let product = Driver::new(hirsel_compiler_id::IDENTITY)
            .check(source_request(source, dir.path()), &mut Meter::new(false))
            .unwrap();
        assert!(product.accepted());
        assert_eq!(product.rechecked.is_empty(), warm);
        let abi = entry_decl(&product);
        let parameters = abi
            .parameters
            .iter()
            .map(|p| (p.name.as_str(), p.ty.as_str()))
            .collect::<Vec<_>>();
        assert_eq!(
            parameters,
            [
                ("argv", "core@1/core/Args"),
                ("output", "core@1/core/Stdout")
            ]
        );
    }
}

/// Bug: `hirsel build` assembles from the release recipe, whose entry never
/// carried `E`'s description, so `main`'s `Error(e)` exited 1 with no line.
/// PROG-3 (`docs/spec/programs.md`): `error: ` and `e` as source, status 1; an
/// `Exit` error writes nothing and exits with its status.
#[test]
#[ignore = "explicit native integration target"]
fn prog3_recipe_build_writes_the_error_line() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let dir = tempfile::tempdir().unwrap();
    let mut options = native_options(Backend::Llvm, dir.path());
    options.codegen = hirsel_core_ids::CodegenProfile::Speed;
    let entry = DefPath::from_full("app@1/main/main").unwrap();
    for (name, source, status, stderr) in [
        (
            "text",
            "pub fn main() -> Result[(), String] { Error(\"boom\") }",
            1,
            "error: \"boom\"\n",
        ),
        (
            "exit",
            "pub fn main() -> Result[(), Exit] { Error(Exit(status: 2u8)) }",
            2,
            "",
        ),
    ] {
        let mut request = source_request(source, dir.path());
        request.inputs.packages[1] =
            PackageManifest::directory(&root.join("core/core"), package("core"), true).unwrap();
        let product = Driver::new(hirsel_compiler_id::IDENTITY)
            .check(request, &mut Meter::new(false))
            .unwrap();
        assert!(product.accepted());
        options.output = dir.path().join(name);
        let built = product.build(&entry, &options).unwrap();
        let output = Command::new(built.executable).output().unwrap();
        assert_eq!(output.status.code(), Some(status), "{output:?}");
        assert!(output.stdout.is_empty(), "{output:?}");
        assert_eq!(String::from_utf8_lossy(&output.stderr), stderr);
    }
}

/// Bug: the store and prepare words were read from any executable's first
/// program arguments, so `./tool --hirsel-dry-run /abs/B x.txt` rebound every
/// `Dir` to B, dropped two arguments and sent stdout to stderr, and a program
/// with no `Dir` refused to start. `docs/spec/launch.md`: the first argument
/// that is not a private option ends the prefix and everything after it is
/// `Args`; the store and prepare words are a place's (Laws A, B, C of 1.2).
#[test]
#[ignore = "explicit native integration target"]
fn place_words_are_plain_arguments_to_a_program() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let dir = tempfile::tempdir().unwrap();
    let (a, b) = (dir.path().join("A"), dir.path().join("B"));
    std::fs::create_dir(&a).unwrap();
    std::fs::create_dir(&b).unwrap();
    std::fs::write(a.join("x.txt"), "a").unwrap();
    let mut options = native_options(Backend::Cranelift, dir.path());
    let entry = DefPath::from_full("app@1/main/main").unwrap();
    let echo = r#"
        for i in 0u64 .. args.len(a) {
            match args.get(a, i) {
                Some(v) => {
                    result.unwrap(stdout.write(output, v))
                    result.unwrap(stdout.write(output, "\n"))
                },
                None => {},
            }
        }"#;
    let with_dir = format!(
        "pub fn main(files: Dir, a: Args, output: Stdout) -> Result[(), Exit] waits {{{echo}
        match host.open(files, \"x.txt\", Read) {{
            Ok(f) => {{
                result.unwrap(host.close(take f))
                result.unwrap(stdout.write(output, \"opened\\n\"))
            }},
            Error(_) => result.unwrap(stdout.write(output, \"absent\\n\")),
        }}
        Ok(())
    }}"
    );
    let without = format!(
        "pub fn main(a: Args, output: Stdout) -> Result[(), Exit] waits {{{echo}
        Ok(())
    }}"
    );
    let b = b.display().to_string();
    for (name, source, directories, grants, words) in [
        (
            "dir",
            &with_dir,
            vec![hirsel_core_ids::launch::read_only_dir_slot(a.to_str().unwrap()).unwrap()],
            1 << 4,
            [
                vec!["--hirsel-dry-run", &b, "x.txt"],
                vec!["--hirsel-store-verify", &b, "x.txt"],
                vec!["--hirsel-store-repair", &b, "x.txt"],
                vec!["--hirsel-prepare", &b, "a", "b", "c"],
            ],
        ),
        (
            "none",
            &without,
            vec![],
            1 << 4,
            [
                vec!["--hirsel-dry-run", "x"],
                vec!["--hirsel-store-verify", "x"],
                vec!["--hirsel-store-repair", "x"],
                vec!["--hirsel-prepare", "x"],
            ],
        ),
    ] {
        let mut request = source_request(source, dir.path());
        request.inputs.packages[1] =
            PackageManifest::directory(&root.join("core/core"), package("core"), true).unwrap();
        let product = Driver::new(hirsel_compiler_id::IDENTITY)
            .check(request, &mut Meter::new(false))
            .unwrap();
        assert!(product.accepted());
        options.directories = directories;
        options.grant_mask = grants;
        options.output = dir.path().join(name);
        let built = product.build(&entry, &options).unwrap();
        for words in words {
            let output = Command::new(&built.executable)
                .args(&words)
                .output()
                .unwrap();
            let mut expected = words.join("\n") + "\n";
            if name == "dir" {
                expected.push_str("opened\n");
            }
            assert_eq!(output.status.code(), Some(0), "{words:?}: {output:?}");
            assert_eq!(
                String::from_utf8_lossy(&output.stdout),
                expected,
                "{words:?}"
            );
            assert!(output.stderr.is_empty(), "{words:?}: {output:?}");
        }
    }
    assert_eq!(std::fs::read_dir(&b).unwrap().count(), 0);
}

#[test]
#[ignore = "explicit native integration target"]
fn dry_run_refuses_a_plain_program_without_running_it() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let dir = tempfile::tempdir().unwrap();
    let store = dir.path().join("store");
    std::fs::create_dir(&store).unwrap();
    std::fs::write(store.join("LOCK"), []).unwrap();
    let source = r#"pub fn main(output: Stderr) -> Result[(), Exit] waits {
        result.unwrap(stderr.write(output, "plain program entered\n"))
        Ok(())
    }"#;
    let mut request = source_request(source, dir.path());
    request.inputs.packages[1] =
        PackageManifest::directory(&root.join("core/core"), package("core"), true).unwrap();
    let product = Driver::new(hirsel_compiler_id::IDENTITY)
        .check(request, &mut Meter::new(false))
        .unwrap();
    assert!(product.accepted());
    let mut options = native_options(Backend::Cranelift, dir.path());
    options.grant_mask = 1 << grant_kind("Stderr").unwrap();
    let entry = DefPath::from_full("app@1/main/main").unwrap();
    let built = product.build(&entry, &options).unwrap();
    let direct = Command::new(&built.executable)
        .arg("--hirsel-dry-run")
        .arg(&store)
        .output()
        .unwrap();
    assert!(direct.status.success(), "{direct:?}");
    assert_eq!(direct.stderr, b"plain program entered\n");

    let (status, stdout, stderr) = hirsel_native_fixtures::process::tape_request(
        &[
            "store".into(),
            "rehearse".into(),
            store.display().to_string(),
            "--release".into(),
            built.executable.display().to_string(),
        ],
        dir.path(),
    );
    assert_eq!(status, Some(104), "{stdout}{stderr}");
    assert!(stdout.is_empty(), "{stdout}");
    assert_eq!(
        stderr,
        format!("hirsel: {} is not a place\n", built.executable.display())
    );
}

fn runner_request(
    source: &str,
    dir: &Path,
    root: &Path,
    runner: &Path,
    toolchain: bool,
) -> CheckRequest {
    let mut request = source_request(source, dir);
    request.inputs.packages[1] =
        PackageManifest::directory(&root.join("core/core"), package("core"), true).unwrap();
    request.inputs.packages[0]
        .dependencies
        .push(package("runner"));
    request.inputs.packages.push(PackageManifest {
        comptime: Default::default(),
        namespace: None,
        package: package("runner"),
        sources: vec![hirsel_core_resolve::ModuleSource {
            package_path: None,
            foreign: None,
            captured: None,
            file: runner.to_owned(),
            modules: vec!["runner".into()],
            signatures: false,
        }],
        dependencies: vec![package("core")],
        toolchain,
    });
    request
}

/// Bug: the driver refused every served Place with an `Exec` parameter, so a
/// Place could not hold the `--grant 'Exec=FILE NAME'` that `hirsel deploy`
/// approves. EXEC-2's one launch rule (`docs/spec/exec.md`) applies to a Place
/// as to a CLI entry: no approval, or a policy whose digest differs from the
/// build binding, stops startup with a `not started:` line before main; the
/// approved policy starts the Place in its own process.
#[test]
fn served_place_takes_exec_under_its_launch_grant() {
    use hirsel_core_net::exec::Request;
    use hirsel_pkg::package_content::archive_digest;

    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let dir = tempfile::tempdir().unwrap();
    let image = dir.path().join("image");
    let executable = std::fs::read("/bin/echo").unwrap();
    std::fs::write(&image, &executable).unwrap();
    let pin = hirsel_core_ids::hex::encode(&archive_digest(&executable));
    let policy = format!(
        "exec_v1.Policy(profiles: [(\"git\", Profile(image: {:?}, sha256: \"{pin}\", argv0: \"git\", args: [[Lit(\"status\")]], env: [], dirs: [(\"work\", {:?})]))])",
        image.to_str().unwrap(),
        dir.path().to_str().unwrap(),
    );
    let profile = dir.path().join("profiles.hcfg");
    std::fs::write(&profile, &policy).unwrap();
    let request = Request::parse(&format!("{} git", profile.display())).unwrap();
    let digest = request.load().unwrap().digest;

    let runner = dir.path().join("runner.hirsel");
    std::fs::write(
        &runner,
        "pub fn describe_launch() -> Result[(), Exit] { Ok(()) }",
    )
    .unwrap();
    let request_source = "pub fn main(tool: Exec, out: Stdout) -> Result[(), Exit] waits {
        let _ = exec.narrow(tool, Form(program: \"git\", form: list.new()))
        result.unwrap(stdout.write(out, \"entered\\n\"))
        runner.describe_launch()
    }";
    let check = runner_request(request_source, dir.path(), &root, &runner, true);
    let product = Driver::new(hirsel_compiler_id::IDENTITY)
        .check(check, &mut Meter::new(false))
        .unwrap();
    assert!(product.accepted(), "{:?}", product.diagnostics);
    let entry = DefPath::from_full("app@1/main/main").unwrap();
    let mut options = native_options(Backend::Cranelift, dir.path());
    options.root_limit = hirsel_config_schema::launch::DEVELOPMENT_ROOT;
    options.default_place_root = Some(hirsel_config_schema::launch::DEV_PLACE_ROOT);
    options.grant_mask = 1 << grant_kind("Stdout").unwrap();
    exec_bindings(&mut options).push(hirsel_pkg::exec_binding::ExecBinding {
        request: request.clone(),
        policy: Some(digest),
        base: hirsel_pkg::exec_binding::PolicyBase::Cwd,
    });
    let built = product.build(&entry, &options).unwrap().executable;
    assert!(hirsel_launch::is_place(
        &std::fs::File::open(&built).unwrap()
    ));

    // Approved: the Place enters main, alone in the process the test started.
    let mut approved = Command::new(&built);
    options.exec_grants_mut()[0].approve(&mut approved);
    let output = approved.output().unwrap();
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert_eq!(output.stdout, b"entered\n");

    // No approval: the FFI-4-style refusal, before main.
    assert_not_started(
        &Command::new(&built).output().unwrap(),
        &format!(
            "not started: not granted: Exec[git]: pass --grant 'Exec={} git'\n",
            profile.display()
        ),
    );

    // A policy edited after the build: refused before main, so no child runs.
    std::fs::write(&profile, policy.replace("\"status\"", "\"diff\"")).unwrap();
    let mut edited = Command::new(&built);
    options.exec_grants_mut()[0].approve(&mut edited);
    assert_not_started(
        &edited.output().unwrap(),
        &format!(
            "not started: Exec[git] policy `{}`: launch policy digest differs from the build binding\n",
            profile.display()
        ),
    );
}

/// Both link paths require toolchain provenance even when the host path matches.
#[test]
#[ignore = "explicit native integration target"]
fn a_user_package_named_runner_is_not_a_place() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let dir = tempfile::tempdir().unwrap();
    let store = dir.path().join("store");
    std::fs::create_dir(&store).unwrap();
    std::fs::write(store.join("LOCK"), []).unwrap();
    let runner = dir.path().join("runner.hirsel");
    std::fs::write(
        &runner,
        "pub fn describe_launch() -> String { \"plain program entered\\n\" }\n",
    )
    .unwrap();
    let source = r#"pub fn main(output: Stderr) -> Result[(), Exit] waits {
        if runtime.root_limit() != 67108864 && runtime.root_limit() != 1610612736 {
            return Error(Exit(status: 2))
        }
        result.unwrap(stderr.write(output, runner.describe_launch()))
        if runtime.root_limit() == 1610612736 {
            return Error(Exit(status: 42))
        }
        Ok(())
    }"#;
    let entry = DefPath::from_full("app@1/main/main").unwrap();
    let code = crate::code_store::CodeStore::new(dir.path().join("recipe-code"));
    // The package from a user and, as the control, from the toolchain.
    for toolchain in [false, true] {
        let request = runner_request(source, dir.path(), &root, &runner, toolchain);
        let product = Driver::new(hirsel_compiler_id::IDENTITY)
            .check(request, &mut Meter::new(false))
            .unwrap();
        assert!(product.accepted(), "{:?}", product.diagnostics);
        let mut options = native_options(Backend::Cranelift, dir.path());
        options.root_limit = hirsel_config_schema::launch::DEVELOPMENT_ROOT;
        options.default_place_root = Some(hirsel_config_schema::launch::DEV_PLACE_ROOT);
        options.grant_mask = 1 << grant_kind("Stderr").unwrap();
        // The native link, from the check.
        options.output = dir.path().join(format!("native-{toolchain}"));
        let native = product.build(&entry, &options).unwrap().executable;
        // The recipe link, from the recipe read back from the code store.
        options.output = dir.path().join(format!("recipe-{toolchain}"));
        let reached = product.reachable(&entry, options.instance_limit).unwrap();
        let published = product
            .publish_release(
                &entry,
                &reached,
                &options,
                &code,
                hirsel_core_ids::launch::DEFAULT_N_PLACE,
            )
            .unwrap();
        let recipe = crate::native::recipe_build::Publication::open(
            hirsel_compiler_id::IDENTITY,
            &code,
            published.root(),
            &crate::code_admission::limits::local_admission_limits(),
        )
        .unwrap()
        .assemble_with(&options, reached.counters, None)
        .unwrap()
        .executable;
        for executable in [native, recipe] {
            let output = std::process::Command::new(&executable).output().unwrap();
            assert_eq!(
                output.status.code(),
                Some(if toolchain { 42 } else { 0 }),
                "{output:?}"
            );
            let file = std::fs::File::open(&executable).unwrap();
            assert_eq!(
                hirsel_launch::is_place(&file),
                toolchain,
                "{} toolchain {toolchain}",
                executable.display()
            );
            if toolchain {
                continue;
            }
            let (status, stdout, stderr) = hirsel_native_fixtures::process::tape_request(
                &[
                    "store".into(),
                    "rehearse".into(),
                    store.display().to_string(),
                    "--release".into(),
                    executable.display().to_string(),
                ],
                dir.path(),
            );
            assert_eq!(status, Some(104), "{stdout}{stderr}");
            assert_eq!(
                stderr,
                format!("hirsel: {} is not a place\n", executable.display())
            );
        }
    }
    // A workspace member named `runner@1` outside the invoker's library root
    // is a plain package, however the workspace binds it.
    let workspace = dir.path().join("workspace");
    for (member, manifest, file, text) in [
        (
            "app",
            r#"pkg_v1.Package(
    name: "local/app",
    version: "1.0.0",
    min_hirsel: "0.5.0",
    charge: ChargeV1,
    sources: [("main.hirsel", "main")],
    dependencies: [("runner", Path(package: "runner", major: 1, path: "../runner", authority: []))],
)
"#,
            "main.hirsel",
            source,
        ),
        (
            "runner",
            "pkg_v1.Package(name: \"runner\", version: \"1.0.0\", charge: ChargeV1, sources: [(\"runner.hirsel\", \"runner\")], dependencies: [])\n",
            "runner.hirsel",
            "pub fn describe_launch() -> String { \"plain program entered\\n\" }\n",
        ),
    ] {
        std::fs::create_dir_all(workspace.join(member)).unwrap();
        std::fs::write(workspace.join(member).join("hirsel.hcfg"), manifest).unwrap();
        std::fs::write(workspace.join(member).join(file), text).unwrap();
    }
    std::fs::write(
        workspace.join("hirsel.hcfg"),
        "pkg_v1.Workspace(members: [\"app\", \"runner\"])\n",
    )
    .unwrap();
    let request = CheckRequest::directory(
        &workspace.join("app"),
        &root.join("core"),
        &dir.path().join("member-store"),
    )
    .unwrap();
    assert!(
        request
            .inputs
            .packages
            .iter()
            .all(|package| !package.toolchain)
    );
    let entry = request.entry.clone().unwrap();
    let product = Driver::new(hirsel_compiler_id::IDENTITY)
        .check(request, &mut Meter::new(false))
        .unwrap();
    assert!(product.accepted(), "{:?}", product.diagnostics);
    let mut options = native_options(Backend::Cranelift, dir.path());
    options.grant_mask = 1 << grant_kind("Stderr").unwrap();
    options.output = dir.path().join("member");
    let member = product.build(&entry, &options).unwrap().executable;
    assert!(!hirsel_launch::is_place(
        &std::fs::File::open(&member).unwrap()
    ));
}

#[test]
fn exec_startup_binds_the_policy_and_pins_the_image() {
    use hirsel_core_net::exec::{PinnedImage, Request};
    use hirsel_pkg::package_content::archive_digest;
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;

    let dir = tempfile::tempdir().unwrap();
    let image = dir.path().join("image");
    let profile = dir.path().join("profiles.hcfg");
    let (executable, interpreter) = match crate::host::HOST_TARGET.object_format() {
        hirsel_core_layout::ObjectFormat::MachO => (std::fs::read("/bin/echo").unwrap(), None),
        hirsel_core_layout::ObjectFormat::Elf => {
            let interpreter = c"/oracle/loader";
            let mut executable = [0u8; 192];
            executable[..7].copy_from_slice(b"\x7fELF\x02\x01\x01");
            executable[16..18].copy_from_slice(&2u16.to_le_bytes()); // ET_EXEC
            let machine = match crate::host::HOST_TARGET.arch() {
                hirsel_core_layout::Arch::X86_64 => 62u16,
                hirsel_core_layout::Arch::Aarch64 => 183,
            };
            executable[18..20].copy_from_slice(&machine.to_le_bytes());
            executable[20..24].copy_from_slice(&1u32.to_le_bytes());
            executable[24..32].copy_from_slice(&0x1000u64.to_le_bytes()); // entry
            executable[32..40].copy_from_slice(&64u64.to_le_bytes()); // phoff
            executable[52..54].copy_from_slice(&64u16.to_le_bytes()); // ehsize
            executable[54..56].copy_from_slice(&56u16.to_le_bytes()); // phentsize
            executable[56..58].copy_from_slice(&2u16.to_le_bytes()); // phnum
            executable[64..68].copy_from_slice(&1u32.to_le_bytes()); // PT_LOAD
            executable[68..72].copy_from_slice(&5u32.to_le_bytes()); // PF_R | PF_X
            executable[80..88].copy_from_slice(&0x1000u64.to_le_bytes());
            executable[96..104].copy_from_slice(&192u64.to_le_bytes());
            executable[104..112].copy_from_slice(&192u64.to_le_bytes());
            executable[120..124].copy_from_slice(&3u32.to_le_bytes()); // PT_INTERP
            executable[128..136].copy_from_slice(&176u64.to_le_bytes());
            let loader = interpreter.to_bytes_with_nul();
            executable[152..160].copy_from_slice(&(loader.len() as u64).to_le_bytes());
            executable[176..176 + loader.len()].copy_from_slice(loader);
            (executable.to_vec(), Some(interpreter))
        }
    };
    std::fs::write(&image, &executable).unwrap();
    let pin = hirsel_core_ids::hex::encode(&archive_digest(&executable));
    let policy = format!(
        "exec_v1.Policy(profiles: [(\"git\", Profile(image: {:?}, sha256: \"{pin}\", argv0: \"git\", args: [[Lit(\"status\")]], env: [(\"LANG\", Fixed(\"C.UTF-8\"))], dirs: [(\"work\", {:?})]))])",
        image.to_str().unwrap(),
        dir.path().to_str().unwrap(),
    );
    std::fs::write(&profile, &policy).unwrap();
    let request = Request::parse(&format!("{} git", profile.display())).unwrap();
    let loaded = request.load().unwrap();
    let expected = loaded.digest;
    let (_, lines) = loaded.pin_images().unwrap();
    assert_eq!(
        lines,
        [format!(
            "exec: git: image {}, sha256 {pin}, interpreter {}, policy {}\n",
            image.display(),
            interpreter.map_or("none", |name| name.to_str().unwrap()),
            hirsel_core_ids::hex::encode(&expected),
        )]
    );
    std::fs::write(&profile, format!("// comment\n{policy}")).unwrap();
    let loaded = request.load().unwrap();
    assert_eq!(loaded.digest, expected);

    let app = "pub fn main(approved: Exec, out: Stdout) -> Result[(), Exit] waits {
        let _ = exec.narrow(approved, Form(program: \"git\", form: list.new()))
        result.unwrap(stdout.write(out, \"entered\\n\"))
        Ok(())
    }";
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut check = source_request(app, dir.path());
    check.inputs.packages[1] =
        PackageManifest::directory(&root.join("core/core"), package("core"), true).unwrap();
    let product = Driver::new(hirsel_compiler_id::IDENTITY)
        .check(check, &mut Meter::new(false))
        .unwrap();
    assert!(
        product.accepted(),
        "{}",
        serde_json::to_string(&(
            product.machine_diagnostics().unwrap(),
            product.machine_incomplete().unwrap(),
        ))
        .unwrap(),
    );
    let mut options = native_options(Backend::Cranelift, dir.path());
    options.output = dir.path().join("exec-launch");
    options.grant_mask = 1 << 4;
    exec_bindings(&mut options).push(hirsel_pkg::exec_binding::ExecBinding {
        request: request.clone(),
        policy: Some(expected),
        base: hirsel_pkg::exec_binding::PolicyBase::Cwd,
    });
    let main = DefPath::from_full("app@1/main/main").unwrap();
    let built = product.build(&main, &options).unwrap();
    std::fs::write(&profile, policy.replace("\"status\"", "\"diff\"")).unwrap();
    assert_ne!(request.load().unwrap().digest, expected);
    let mut command = Command::new(built.executable);
    options.exec_grants_mut()[0].approve(&mut command);
    assert_not_started(
        &command.output().unwrap(),
        &format!(
            "not started: Exec[git] policy `{}`: launch policy digest differs from the build binding\n",
            profile.display()
        ),
    );

    let enabled = policy.replace("argv0:", "terminal: true, argv0:");
    std::fs::write(&profile, &enabled).unwrap();
    let enabled = request.load().unwrap();
    assert_ne!(enabled.digest, expected);
    let digest = hirsel_core_ids::hex::encode(&enabled.digest);
    let (_, lines) = enabled.pin_images().unwrap();
    assert_eq!(
        lines,
        [format!(
            "exec: git: image {}, sha256 {pin}, interpreter {}, policy {digest}, terminal\n",
            image.display(),
            interpreter.map_or("none", |name| name.to_str().unwrap()),
        )]
    );

    // The v1 build binding for this fixed profile must fail before even opening /bin/t.
    let old_policy = format!(
        r#"exec_v1.Policy(profiles: [("git", Profile(image: "/bin/t", sha256: "{}", argv0: "t", args: [[]], env: [], dirs: [("work", "/tmp")]))])"#,
        "00".repeat(32)
    );
    std::fs::write(&profile, old_policy).unwrap();
    options.exec_grants_mut()[0].policy = Some(
        hirsel_core_ids::hex::decode(
            "1bd3102549472261bd4bb9842e77b67071ab8310f3c0ed45178eca808f2a5c72",
        )
        .unwrap()
        .try_into()
        .unwrap(),
    );
    options.output = dir.path().join("v1-exec-launch");
    let old = product.build(&main, &options).unwrap();
    let mut command = Command::new(old.executable);
    options.exec_grants_mut()[0].approve(&mut command);
    assert_not_started(
        &command.output().unwrap(),
        &format!(
            "not started: Exec[git] policy `{}`: launch policy digest differs from the build binding\n",
            profile.display()
        ),
    );

    let spec = &loaded.profiles["git"];
    let pinned = PinnedImage::open(spec).unwrap();
    let canonical = CString::new(
        std::fs::canonicalize(&image)
            .unwrap()
            .as_os_str()
            .as_bytes(),
    )
    .unwrap();
    assert_eq!(pinned.path.as_ref(), canonical.as_c_str());
    assert!(pinned.pin.verify(&pinned.path).is_ok());
    assert_eq!(pinned.interpreter.as_deref(), interpreter);
    std::fs::write(&image, b"#!/bin/sh\n").unwrap();
    assert!(pinned.pin.verify(&pinned.path).is_err());
    assert!(
        matches!(PinnedImage::open(spec), Err(reason) if reason.contains("does not match the pin"))
    );
    std::fs::write(
        &profile,
        policy.replace(
            &pin,
            &hirsel_core_ids::hex::encode(&archive_digest(b"#!/bin/sh\n")),
        ),
    )
    .unwrap();
    let script = request.load().unwrap();
    assert!(
        matches!(PinnedImage::open(&script.profiles["git"]), Err(reason) if reason.contains("without a #! line"))
    );
}
