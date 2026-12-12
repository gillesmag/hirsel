fn prog4_source_rules(backend: Backend) {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let dir = tempfile::tempdir().unwrap();
    let entry = DefPath::from_full("app@1/main/success").unwrap();
    let mut options = native_options(backend, dir.path());
    for (case, source, accepted) in [
        (
            "test-functions",
            include_str!("../../../../core/front/cases/body/test-functions.hirsel"),
            true,
        ),
        (
            "test-signatures-refused",
            include_str!("../../../../core/front/cases/body/test-signatures-refused.hirsel"),
            false,
        ),
        (
            "test-references-refused",
            include_str!("../../../../core/front/cases/body/test-references-refused.hirsel"),
            false,
        ),
    ] {
        let mut request = source_request(source, dir.path());
        request.entry = Some(entry.clone());
        request.inputs.packages[1] =
            PackageManifest::directory(&root.join("core/core"), package("core"), true).unwrap();
        let product = Driver::new(hirsel_compiler_id::IDENTITY)
            .check(request, &mut Meter::new(false))
            .unwrap();
        assert_eq!(
            product.accepted(),
            accepted,
            "{case}: {:?}",
            product.diagnostics
        );
        if !accepted {
            assert!(product.incomplete.is_empty(), "{:?}", product.incomplete);
            assert!(
                product.diagnostics.iter().all(|d| d.rule == "PROG-4"),
                "{:?}",
                product.diagnostics
            );
            continue;
        }
        let built = product.build(&entry, &options).unwrap();
        run_clean(&built.executable, 0);
        // The accepted reference paths run too: direct call and function value.
        let mut request = source_request(source, dir.path());
        let entry = DefPath::from_full("app@1/main/accepted").unwrap();
        request.entry = Some(entry.clone());
        request.inputs.packages[1] =
            PackageManifest::directory(&root.join("core/core"), package("core"), true).unwrap();
        let product = Driver::new(hirsel_compiler_id::IDENTITY)
            .check(request, &mut Meter::new(false))
            .unwrap();
        assert!(product.accepted(), "{:?}", product.diagnostics);
        options.output = dir.path().join("accepted-references");
        let built = product.build(&entry, &options).unwrap();
        run_clean(&built.executable, 0);
    }
}

#[test]
#[ignore = "explicit native integration target"]
fn prog4_signature_and_reference_rules_cranelift() {
    prog4_source_rules(Backend::Cranelift);
}
#[test]
#[ignore = "explicit native integration target"]
fn prog4_signature_and_reference_rules_llvm() {
    prog4_source_rules(Backend::Llvm);
}

#[test]
fn prog4_published_test_marker_and_edits_keep_reference_restrictions() {
    let lib = tempfile::tempdir().unwrap();
    let source = "@test\npub fn probe() -> Result[(), ()] { Ok(()) }\n";
    let mut request = source_request(source, lib.path());
    request.entry = None;
    let (product, image) = Driver::new(hirsel_compiler_id::IDENTITY)
        .produce_image(request, &mut Meter::new(false))
        .unwrap();
    assert!(product.accepted(), "{:?}", product.diagnostics);
    let path = image.unwrap().store_root();
    let image = CoreImage::open(hirsel_compiler_id::IDENTITY, &path)
        .unwrap()
        .unwrap();
    let app = tempfile::tempdir().unwrap();
    let mut request = crate::tests::request(
        "fn call() -> Result[(), ()] { app.main.probe() }",
        app.path(),
    );
    request.inputs.packages[0].package = package("consumer");
    request.inputs.packages[0]
        .dependencies
        .extend([package("core"), package("app")]);
    request.library = LibraryInput::Image(image);
    let refused = Driver::new(hirsel_compiler_id::IDENTITY)
        .check(request, &mut Meter::new(false))
        .unwrap();
    assert_eq!(refused.diagnostics.len(), 1, "{:?}", refused.diagnostics);
    assert_eq!(refused.diagnostics[0].rule, "PROG-4");
    let dir = tempfile::tempdir().unwrap();
    let source =
        "fn probe() -> Result[(), ()] { Ok(()) }\nfn ordinary() -> Result[(), ()] { probe() }\n";
    let mut request = source_request(source, dir.path());
    request.entry = None;
    assert!(
        Driver::new(hirsel_compiler_id::IDENTITY)
            .check(request, &mut Meter::new(false))
            .unwrap()
            .accepted()
    );
    let mut request = source_request(&format!("@test\n{source}"), dir.path());
    request.entry = None;
    let refused = Driver::new(hirsel_compiler_id::IDENTITY)
        .check(request, &mut Meter::new(false))
        .unwrap();
    assert_eq!(refused.diagnostics.len(), 1, "{:?}", refused.diagnostics);
    assert_eq!(refused.diagnostics[0].rule, "PROG-4");
}

#[test]
fn default_check_resolves_frozen_foreign_handles() {
    let law = PackageLaw::new();
    law.write(
        "hirsel.hcfg",
        "pkg_v1.Workspace(members: [\"codec\", \"app\"])\n",
    );
    law.app("app", "dependencies: [(\"codec\", Path(package: \"local/codec\", major: 1, path: \"../codec\", authority: [Foreign]))],");
    law.write(
        "app/main.hirsel",
        "pub fn open(f: Foreign[codec.Codec]) waits { codec.open(f) }\n",
    );
    law.manifest("codec", "local/codec", "1.0.0",
        &format!(r#"sources: [("codec.hirsel", "codec"), ("native.hirsel", "native")], dependencies: [], foreign: Some([
    ("native", Native(
        symbols: "fixture_",
        archives: [
            ArchiveFile(
                target: "{}",
                file: "native.a",
                sha256: "f0a17a43c74d2fe5474fa2fd29c8f14799e777d7d75a2cc4d11c20a6e7b161c5",
            ),
        ],
    )),
]),"#, crate::host::HOST_TARGET.triple()),
    );
    law.write(
        "codec/codec.hirsel",
        r#"
pub opaque type Codec {}
pub opaque type Handle {}

pub fn open(f: Foreign[Codec]) waits {
    if let Some(p) = native.open(f) {
        native.close(f, p)
    }
}
"#,
    );
    law.write(
        "codec/native.hirsel",
        "pub fn open(f: Foreign[codec.Codec]) -> Option[foreign.Ptr[codec.Handle]]\npub fn close(f: Foreign[codec.Codec], take p: foreign.Ptr[codec.Handle]) waits\n",
    );
    law.write("codec/native.a", b"!<arch>\n");
    PackageLaw::pass(law.run(&["check", "app"]));
}

#[test]
fn package_cred_grants_are_per_test_and_replay_uses_the_tape() {
    let law = PackageLaw::new();
    let (east, east_server) = fake_imds(b"fixture-east", b"east-token".to_vec(), 1);
    let (west, west_server) = fake_imds(b"fixture-west", b"west-token".to_vec(), 1);
    law.app("app", &format!(
        "dependencies: [], tests: Some(Tests(sources: [], root_limit: Some(1048576), grants: [Cred(parameter: \"east\", source: \"imds:127.0.0.1:{east}\", policy: \"mac\"), Cred(parameter: \"west\", source: \"imds:127.0.0.1:{west}\", policy: \"mac\")], runs: [])),",
    ));
    law.write(
        "app/main.hirsel",
        r#"
fn check_token(c: Cred, expected: String) -> Result[(), ()] waits {
    let mut key_id = string.with_capacity(64)
    let mut token = string.with_capacity(64)
    let _ = result.unwrap(cred.fetch(c, mut key_id, mut token, Never))
    if token == expected { Ok(()) } else { Error(()) }
}

@test
fn eastward(east: Cred) -> Result[(), ()] waits { check_token(east, "east-token") }
@test
fn westward(west: Cred) -> Result[(), ()] waits { check_token(west, "west-token") }
@test
fn pure() -> Result[(), ()] { Ok(()) }
"#,
    );
    let record = PathBuf::from(env_record_runtime()).canonicalize().unwrap();
    let options = native_options(Backend::Cranelift, law.dir.path());
    let cc = options.link.driver().canonicalize().unwrap();
    let args = [
        "test",
        "app",
        "--libraries",
        law.libraries.to_str().unwrap(),
        "--store",
        law.dir.path().join("store").to_str().unwrap(),
        "--source-core",
        "--json",
        "--runtime",
        record.to_str().unwrap(),
        "--cc",
        cc.to_str().unwrap(),
        "--replay",
        "--expect-verdict",
        "Sealed",
    ]
    .map(str::to_owned);
    let stdout = PackageLaw::pass(hirsel_native_fixtures::process::tape_request(
        &args,
        law.dir.path(),
    ));
    let report = serde_json::from_str::<serde_json::Value>(&stdout).unwrap()["result"].take();
    let tests = report["tests"].as_array().unwrap();
    assert_eq!(tests.len(), 3, "{report}");
    assert!(tests.iter().all(|row| row["passed"] == true), "{report}");
    east_server.join().unwrap();
    west_server.join().unwrap();
}

const PROGRAM_GRANTED: &str = "pub fn main(out: Stdout, clock: Clock) -> Result[(), Exit] waits {\n    let _ = host.mono_ns(clock)\n    result.unwrap(stdout.write(out, \"granted\\n\"))\n    Ok(())\n}\n";

/// Law A (R3): `[program]` grants and limit reach the recipe, so the built
/// executable starts with no flags of its own. Red when the keys are parsed
/// but never applied (the launch refuses `out` and `clock`, status 103).
#[test]
fn program_manifest_grants_build_an_executable_that_starts() {
    let law = PackageLaw::new();
    law.manifest("app", "local/app", "1.0.0", "sources: [(\"main.hirsel\", \"main\")], dependencies: [], build: Some(Build(root_limit: Some(1048576))), program: Some(Program(grants: Some([Stdout, Clock]))),");
    law.write("app/main.hirsel", PROGRAM_GRANTED);
    let (status, stdout, stderr) = law.run(&["build", "app", "--output", "program"]);
    assert_eq!(status, Some(0), "{stdout}\n{stderr}");
    let run = Command::new(law.path("program")).output().unwrap();
    assert_eq!(
        run.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&run.stderr)
    );
    assert_eq!(run.stdout, b"granted\n");
}

/// Law B (R3): a package that declares `[program]` grants takes none from the
/// command line, as `[tests]` does (PROG-4).
#[test]
fn program_manifest_grants_refuse_command_line_grants() {
    let law = PackageLaw::new();
    law.manifest("app", "local/app", "1.0.0", "sources: [(\"main.hirsel\", \"main\")], dependencies: [], program: Some(Program(grants: Some([Stdout, Clock]))),");
    law.write("app/main.hirsel", PROGRAM_GRANTED);
    let reason = "this package declares program grants in hirsel.hcfg. Set dirs and grants there";
    for flags in [&["--dir", "data"][..], &["--grant", "Stdout"]] {
        for command in ["build", "run"] {
            let mut args = vec![command, "app"];
            args.extend(flags);
            let (status, stdout, stderr) = law.run(&args);
            assert_eq!(status, Some(2), "{command} {flags:?}: {stdout}\n{stderr}");
            assert!(
                stderr.ends_with(&format!("hirsel: {reason}\n")),
                "{command} {flags:?}: {stderr}"
            );
        }
    }
}

/// R3: an ungranted entry must fail before writing an executable, including
/// when a dependency grants the missing kinds or a stored recipe omits them.
#[test]
fn program_build_refuses_each_ungranted_parameter_before_output() {
    let law = PackageLaw::new();
    law.write(
        "work/hirsel.hcfg",
        "pkg_v1.Workspace(members: [\"app\", \"util\"])\n",
    );
    let fields = "sources: [(\"main.hirsel\", \"main\")], dependencies: [(\"util\", Path(package: \"local/util\", major: 1, path: \"../util\", authority: []))],";
    law.manifest(
        "work/app",
        "local/app",
        "1.0.0",
        &format!("{fields} program: Some(Program(grants: Some([Clock, Dir(\"data\")]))),"),
    );
    law.library(
        "work/util",
        "local/util",
        "1.0.0",
        "pub fn one() -> u64 { 1u64 }\n",
        "dependencies: [], program: Some(Program(grants: Some([Stdout, Stderr]))),",
    );
    law.write(
        "work/app/main.hirsel",
        "pub fn main(err: Stderr, dir: Dir, clock: Clock, out: Stdout) -> Result[(), Exit] waits {\n    let _ = host.mono_ns(clock)\n    result.unwrap(stdout.write(out, \"x\"))\n    result.unwrap(stderr.write(err, \"x\"))\n    Ok(())\n}\n",
    );
    let refuse = |args: &[&str], missing: &[&str]| {
        let (status, stdout, stderr) = law.run(args);
        assert_eq!(status, Some(2), "{args:?}: {stdout}\n{stderr}");
        assert!(
            !law.path("program").exists(),
            "{args:?} wrote an executable"
        );
        let names = stderr
            .lines()
            .filter_map(|line| line.split_once("not granted: `"))
            .map(|(_, name)| name.trim_end_matches('`'))
            .collect::<Vec<_>>();
        assert_eq!(names, missing, "{args:?}: {stderr}");
        assert!(stderr.contains("hirsel.hcfg [program]"), "{stderr}");
        assert!(stderr.contains("--dir or --grant"), "{stderr}");
    };
    // Explicit program grants are checked before either executable or recipe emission.
    for args in [
        ["build", "work/app", "-o", "program"],
        ["build", "work/app", "--emit", "recipe"],
    ] {
        let (status, stdout, stderr) = law.run(&args);
        assert_eq!(status, Some(1), "{args:?}: {stdout}\n{stderr}");
        assert!(
            !law.path("program").exists(),
            "{args:?} wrote an executable"
        );
        assert!(
            stdout.trim().starts_with("not accepted:"),
            "{args:?}: {stdout}"
        );
        let recipes = law.path("code-store/recipes");
        assert!(
            !recipes.exists() || recipes.read_dir().unwrap().next().is_none(),
            "{args:?} published a recipe"
        );
        let diagnostics: Vec<_> = stderr
            .lines()
            .filter_map(|line| line.split_once(": CAP-4 ").map(|(_, msg)| msg))
            .collect();
        assert_eq!(diagnostics, [("Stderr", "err"), ("Stdout", "out")].map(|(kind, parameter)| format!(
            "grant `{kind}` for parameter `{parameter}` is not in the run's configuration; add `{kind}` to `program.grants` in `hirsel.hcfg`"
        )), "{stderr}");
    }
    // With no manifest grant policy, an unbound recipe can be published but
    // must still refuse both missing parameters when assembled.
    law.manifest("work/app", "local/app", "1.0.0", fields);

    let recipe = PackageLaw::pass(law.run(&[
        "build", "work/app", "--emit", "recipe", "--grant", "Clock", "--dir", "data",
    ]));
    refuse(
        &["build", "--recipe", recipe.trim(), "-o", "program"],
        &["err", "out"],
    );

    // Naming an entry without declaring program grants leaves the CLI in
    // charge. An empty manifest grant list would reject the flags instead.
    law.manifest(
        "work/app",
        "local/app",
        "1.0.0",
        &format!("{fields} program: Some(Program(function: Some(\"main\"))),"),
    );
    law.write("work/app/main.hirsel", PROGRAM_GRANTED);
    refuse(
        &["build", "work/app", "--grant", "Clock", "-o", "program"],
        &["out"],
    );
    PackageLaw::pass(law.run(&[
        "build", "work/app", "--grant", "Clock", "--grant", "Stdout", "-o", "program",
    ]));
    let run = Command::new(law.path("program")).output().unwrap();
    assert!(run.status.success(), "{run:?}");
    assert_eq!(run.stdout, b"granted\n");
}

#[test]
fn test_reports_check_diagnostic_for_unparseable_test_source() {
    let law = PackageLaw::new();
    law.app(
        "app",
        "dependencies: [], tests: Some(Tests(sources: [(\"laws.hirsel\", \"laws\")], root_limit: Some(67108864), grants: [], runs: [])),",
    );
    law.write(
        "app/laws.hirsel",
        "@test\nfn broken() -> Result[(), ()] { Ok(())\n",
    );
    PackageLaw::pass(law.run(&["lock", "app"]));

    let check = law.run(&["check", "app"]);
    assert_eq!(check.0, Some(1), "{}\n{}", check.1, check.2);
    assert!(check.2.contains("LANG-5"), "{check:?}");

    let tested = law.run(&["test", "app"]);
    assert_eq!(tested.0, check.0, "{}\n{}", tested.1, tested.2);
    assert_eq!(tested.2, check.2);
    assert!(!tested.2.contains("no tests found"), "{tested:?}");
}

#[test]
fn bare_driver_names_link_recovery_options() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("main.hirsel"),
        "pub fn main() -> Result[(), ()] { Ok(()) }",
    )
    .unwrap();
    let driver = Path::new("../..").join(std::env::var_os("HIRSEL_DEV_TEST_DRIVER").unwrap());
    for (target, archive) in [
        ("x86_64-unknown-linux-gnu", "HIRSEL_CORE_RT_ARCHIVE"),
        (
            "aarch64-unknown-linux-gnu",
            "HIRSEL_LINK_TEST_AARCH64_RUNTIME",
        ),
    ] {
        let runtime = Path::new("../..").join(std::env::var_os(archive).unwrap());
        let out = std::process::Command::new(&driver)
            .arg("build")
            .arg(dir.path())
            .args(["--libraries", "../../core", "--target", target, "--runtime"])
            .arg(&runtime)
            .env_remove("LLVM_SYS_231_PREFIX")
            .output()
            .unwrap();
        let err = String::from_utf8(out.stderr).unwrap();
        assert_eq!(out.status.code(), Some(2), "{err}");
        assert_eq!(
            err,
            format!(
                "hirsel: no link driver for {target}. \
                Install the Hirsel toolchain with `curl -fsSL https://hirsel.ai/install.sh | sh`, \
                pass --cc /path/to/clang, or set LLVM_SYS_231_PREFIX to an LLVM 23.1 installation with bin/clang.\n"
            )
        );
    }
}
