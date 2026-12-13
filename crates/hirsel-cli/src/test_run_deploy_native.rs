fn operator_state() -> (tempfile::TempDir, PathBuf, PathBuf) {
    use crate::launcher::{admit, private_dir};
    use std::os::unix::fs::PermissionsExt;

    let root = hirsel_cli_launcher::operator_cli::test_root::operator_test_root();
    let base = root.path().to_owned();
    let state = private_dir(base.join("state")).unwrap();
    admit::write_envelope(
        &state,
        &hirsel_core_driver::code_admission::limits::control_limits(),
        Default::default(),
    )
    .unwrap();
    let pin = base.join("contexts.json");
    std::fs::write(
        &pin,
        serde_json::json!({"active":"job","entries":{"job":{
            "kind":"local","state":state,"authority":"00000000000000000000000000000001",
        }}})
        .to_string(),
    )
    .unwrap();
    std::fs::set_permissions(&pin, std::fs::Permissions::from_mode(0o600)).unwrap();
    (root, state, pin)
}

fn deploy_manifest(law: &PackageLaw, grants: &str, recording: bool) -> PathBuf {
    let keep = if recording {
        ", keep: Some(Keep(recordings_days: Some(30)))"
    } else {
        ""
    };
    law.write("deploy/hirsel.hcfg",&format!(r#"pkg_v1.Package(name: "local/app", version: "1.0.0", min_hirsel: "0.4.4", charge: ChargeV1, sources: [], dependencies: [], program: Some(Program(grants: Some([{grants}]))), deploy: Some(Deploy(places: []{keep})))"#));
    law.path("deploy")
}

#[test]
fn foreign_deploy_and_recording_registration_refuse_before_payloads() {
    use hirsel_core_driver::code_admission::{
        AdmissionError, AdmissionStore, ControlConnection, NativeSemantics,
    };
    use hirsel_core_driver::code_store::CodeStore;
    use std::{fs, os::unix::net::UnixStream, time::Duration};

    const GRANT: &str = "Foreign=hirsel.ai/ffi_laws@1/laws/Laws";
    const REFUSAL: &str = "FFI-8: a recording build cannot reach foreign code: hirsel.ai/ffi_laws@1/main/main reaches hirsel.ai/ffi_laws@1/native/touch";

    let law = PackageLaw::new();
    for file in [
        "hirsel.hcfg",
        "laws.hirsel",
        "native.hirsel",
        "tests.hirsel",
        "libffi_laws.a",
        "libffi_laws-aarch64-apple-darwin.a",
    ] {
        let contents = fs::read(law.libraries.join("programs/ffi_laws").join(file)).unwrap();
        law.write(&format!("ffi_laws/{file}"), contents);
    }
    law.write(
        "ffi_laws/main.hirsel",
        r#"
pub fn main(f: Foreign[laws.Laws]) -> Result[(), Exit] {
    let _ = native.touch(f)
    Ok(())
}
"#,
    );
    let source = law.path("code-store");
    // The host has published bounds, but each refusal must come before connecting.
    let (_operator_root, state, pin) = operator_state();
    let envelope = fs::read(state.join("admission")).unwrap();
    let request = |args: &[&str]| {
        let args = args.iter().map(|arg| (*arg).to_owned()).collect::<Vec<_>>();
        hirsel_native_fixtures::process::tape_request(&args, law.dir.path())
    };
    for engine in ["cranelift", "llvm"] {
        let root = PackageLaw::pass(law.run(&[
            "build",
            "--emit",
            "recipe",
            "ffi_laws",
            "--backend",
            engine,
            "--grant",
            GRANT,
        ]));
        let root = root.trim();
        for (grants, record, reason) in [
            (
                "",
                false,
                format!(
                    "the recipe grants {GRANT}; {} does not approve it: add Foreign(\"hirsel.ai/ffi_laws@1/laws/Laws\") to program.grants",
                    law.path("deploy/hirsel.hcfg").display()
                ),
            ),
            (
                "Foreign(\"hirsel.ai/ffi_laws@1/laws/Laws\")",
                true,
                REFUSAL.to_owned(),
            ),
        ] {
            let spec = deploy_manifest(&law, grants, record);
            let (status, out, error) = request(&[
                "deploy",
                "--set",
                "deploy.trusted=true",
                "--recipe",
                root,
                "--context",
                pin.to_str().unwrap(),
                spec.to_str().unwrap(),
                "--code-store",
                source.to_str().unwrap(),
                "--json",
            ]);
            assert_eq!(status, Some(2), "{out}\n{error}");
            let payload: serde_json::Value = serde_json::from_str(&out).unwrap();
            assert_eq!(payload["error"]["message"], reason);
        }
        assert_eq!(fs::read(state.join("admission")).unwrap(), envelope);
        assert_eq!(fs::read_dir(&state).unwrap().count(), 1);
        assert!(!law.path("recordings").exists());

        // A recording admission refuses the attested recipe before any Need, so no
        // object is staged.
        let root = hirsel_core_driver::native::recipe_build::parse_root(root).unwrap();
        let (mut client, peer) = UnixStream::pair().unwrap();
        let code = law.path("host-code");
        let mut limits = hirsel_core_driver::code_admission::limits::local_admission_limits();
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        limits.outstanding = 4096;
        std::thread::scope(|scope| {
            let sender = scope.spawn(|| {
                hirsel_core_driver::code_admission::send_release_until(
                    &mut client,
                    &CodeStore::new(&source),
                    root,
                    &limits,
                    deadline,
                )
            });
            let approved = BTreeSet::from(["hirsel.ai/ffi_laws@1/laws/Laws".to_owned()]);
            let admission = AdmissionStore::open(&code, 1 << 20).unwrap();
            let mut peer = ControlConnection::local(peer);
            match admission.admit_for_runtime(
                &mut peer,
                &limits,
                deadline,
                &NativeSemantics,
                true,
                Some(&approved),
                None,
                None,
                None,
                &hirsel_core_driver::code_admission::Verdicts::new(hirsel_compiler_id::IDENTITY),
            ) {
                Err(AdmissionError::RecordingForeign(reason)) => {
                    assert_eq!(reason, REFUSAL);
                    peer.refuse_before_need(&reason, deadline).unwrap();
                }
                Err(error) => panic!("recording admission failed otherwise: {error}"),
                Ok(_) => panic!("recording admission admitted foreign code"),
            }
            drop(peer);
            match sender.join().unwrap() {
                Err(AdmissionError::Refused(reason)) => assert_eq!(reason, REFUSAL),
                other => panic!("sender saw {other:?}"),
            }
        });
        fs::remove_dir_all(&code).unwrap();
    }
}

#[test]
fn exec_test_and_deploy_require_the_exact_profile_approval() {
    let law = PackageLaw::new();
    law.app(
        "app",
        "dependencies: [], tests: Some(Tests(sources: [], root_limit: Some(67108864), grants: [Exec(policy: \"profiles.hcfg\", profiles: [\"git\"])], runs: [])),",
    );
    law.write(
        "app/main.hirsel",
        "pub fn main(e: Exec) -> Result[(), Exit] { Ok(()) }\n\
         @test\nfn granted(e: Exec) -> Result[(), ()] { Ok(()) }\n\
         @test\nfn ungranted() -> Result[(), ()] { Ok(()) }\n",
    );
    law.write(
        "profiles.hcfg",
        "exec_v1.Policy(profiles: [(\"git\", Profile(image: \"/unused\", sha256: \"0000000000000000000000000000000000000000000000000000000000000000\", argv0: \"git\", args: [[]], env: [], dirs: [(\"work\", \"/unused\")]))])",
    );
    let (status, stdout, stderr) = law.run(&[
        "test",
        "app",
        "--json",
        "--grant",
        "Exec=./profiles.hcfg git",
    ]);
    assert_eq!(status, Some(1), "{stdout}\n{stderr}");
    let json = serde_json::from_str::<serde_json::Value>(&stdout).unwrap()["result"].take();
    let tests = json["tests"].as_array().unwrap();
    assert_eq!(tests.len(), 2);
    assert_eq!(tests[0]["definition"], "local/app@1/main/granted");
    assert_eq!(tests[0]["passed"], false);
    assert_eq!(tests[1]["definition"], "local/app@1/main/ungranted");
    assert_eq!(tests[1]["passed"], true);
    assert!(
        stdout.contains(
            "not granted: Exec[git]: pass --grant 'Exec=profiles.hcfg git' to hirsel test"
        ),
        "{stdout}"
    );

    let source = law.path("code-store");
    let source = source.to_str().unwrap();
    let root = PackageLaw::pass(law.run(&[
        "build",
        "--emit",
        "recipe",
        "app",
        "--grant",
        "Exec=profiles.hcfg git",
    ]));
    let (_operator_root, _state, pin) = operator_state();
    let spec = deploy_manifest(
        &law,
        "Exec(policy: \"./profiles.hcfg\", profiles: [\"git\"])",
        false,
    );
    let args = [
        "deploy",
        "--recipe",
        root.trim(),
        "--code-store",
        source,
        "--context",
        pin.to_str().unwrap(),
        spec.to_str().unwrap(),
        "--json",
    ]
    .map(str::to_owned);
    let (status, stdout, stderr) =
        hirsel_native_fixtures::process::tape_request(&args, law.dir.path());
    assert_eq!(status, Some(2), "{stdout}\n{stderr}");
    let envelope: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    let manifest = law.path("deploy/hirsel.hcfg").display().to_string();
    assert_eq!(
        envelope["error"]["message"],
        format!(
            "the recipe grants Exec=profiles.hcfg git; {manifest} does not approve it: add Exec(policy: \"profiles.hcfg\", profiles: [\"git\"]) to program.grants"
        )
    );
    // D6: `next` is the program.grants edit, then the same deploy again.
    let next = envelope["next"].as_array().unwrap();
    assert_eq!(next[0]["kind"], "edit", "{envelope}");
    assert_eq!(next[0]["fix"]["edits"][0]["module"], manifest);
    assert_eq!(
        next[0]["fix"]["edits"][0]["text"],
        ", Exec(policy: \"profiles.hcfg\", profiles: [\"git\"])"
    );
    let mut argv = vec!["hirsel".to_owned()];
    argv.extend(args.iter().cloned());
    argv.retain(|word| word != spec.to_str().unwrap());
    argv.insert(2, spec.display().to_string());
    assert_eq!(next[1]["argv"], serde_json::json!(argv), "{envelope}");
}

#[test]
fn invalid_stack_is_refused_before_a_host_request() {
    let law = PackageLaw::new();
    let (_root, state, pin) = operator_state();
    std::fs::remove_file(&pin).unwrap();
    let member = include_str!("../../hirsel-config-schema/fixtures/stack.hcfg");
    let invalid = member.replace(
        "places: [],",
        r#"places: [], readiness: Some([Healthy("missing")]),"#,
    );
    law.write("deploy/hirsel.hcfg", &invalid);
    let envelope = std::fs::read(state.join("admission")).unwrap();
    let directory = law.path("deploy");
    let args = [
        "deploy",
        directory.to_str().unwrap(),
        "--plan",
        "--context",
        pin.to_str().unwrap(),
        "--json",
    ]
    .map(str::to_owned);
    let (status, out, error) = hirsel_native_fixtures::process::tape_request(&args, law.dir.path());
    assert_eq!(status, Some(2), "{out}\n{error}");
    let result: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(result["error"]["field"], "manifest", "{result}");
    assert!(
        result["error"]["message"]
            .as_str()
            .unwrap()
            .contains("unknown readiness reference"),
        "{result}"
    );
    assert_eq!(result["outcome"]["effect"], "none");
    assert!(result["operation"].is_null());
    assert_eq!(std::fs::read(state.join("admission")).unwrap(), envelope);
    assert!(!state.join("catalog").exists());
}

#[test]
fn local_test_fixture_binds_the_named_directory_read_only() {
    let law = PackageLaw::new();
    law.app(
        "app",
        r#"dependencies: [("std", Toolchain(package: "std", major: 1, authority: []))],
           tests: Some(Tests(sources: [], root_limit: Some(67108864), grants: [], runs: [])),"#,
    );
    law.write("testdata/assets/answer.txt", b"fixture contents");
    law.write(
        "app/main.hirsel",
        r#"
@test
fn reads_assets(assets: Dir) -> Result[(), ()] waits {
    let mut data: Bytes = list.new()
    let Ok(()) = std.file.read(assets, mut data, "answer.txt") else { return Error(()) }
    if data != b"fixture contents" {
        return Error(())
    }
    match std.file.write(assets, "unexpected.txt", b"should not write") {
        Ok(_) => Error(()),
        Error(_) => Ok(()),
    }
}
"#,
    );
    let (status, stdout, stderr) = law.run(&["test", "app"]);
    let output = format!("{stdout}\n{stderr}");
    assert_eq!(status, Some(1), "{output}");
    assert!(output.contains("`--fixture assets=<dir>`"), "{output}");
    assert!(!output.contains("pass --dir"), "{output}");
    let stdout = PackageLaw::pass(law.run(&[
        "test",
        "app",
        "--fixture",
        "assets=testdata/assets",
        "--json",
    ]));
    let report = serde_json::from_str::<serde_json::Value>(&stdout).unwrap()["result"].take();
    assert_eq!(
        report["tests"][0]["definition"],
        "local/app@1/main/reads_assets"
    );
    assert_eq!(report["tests"][0]["passed"], true, "{report}");
    assert!(!law.path("testdata/assets/unexpected.txt").exists());
}

#[test]
fn run_manifest_directory_refusal_points_to_program_grants() {
    let law = PackageLaw::new();
    law.app(
        "app",
        "dependencies: [], program: Some(Program(grants: Some([]))),",
    );
    law.write(
        "app/main.hirsel",
        "pub fn main(files: Dir) -> Result[(), Exit] { Ok(()) }\n",
    );
    let (status, stdout, stderr) = law.run(&["run", "app"]);
    let output = format!("{stdout}\n{stderr}");
    assert_eq!(status, Some(1), "{output}");
    assert!(
        output.contains("add `Dir(\"<dir>\")` to `program.grants` in `hirsel.hcfg`"),
        "{output}"
    );
    assert!(!output.contains("--fixture"), "{output}");
}

#[test]
fn workspace_test_grants_contained_foreign_and_explicit_exec() {
    use hirsel_pkg::package_content::archive_digest;
    let law = PackageLaw::new();
    law.write("hirsel.hcfg", r#"pkg_v1.Workspace(members: ["app"])"#);
    law.write(
        "app/hirsel.hcfg",
        r#"pkg_v1.Package(name: "local/app", version: "1.0.0", min_hirsel: "0.4.4",
           charge: ChargeV1, sources: [("laws.hirsel", "laws"), ("native.hirsel", "native"),
               ("wasi.hirsel", "wasi")],
           dependencies: [],
           foreign: Some([("native", Contained(
               symbols: "hwl_", file: "box.wasm",
               sha256: "3114870b9be53676e3e932272e06ba8205f1865da56902d6ff7a37c99b36afc7",
               imports: Some([("wasi_snapshot_preview1", "wasi")])
           ))]),
           tests: Some(Tests(sources: [("tests.hirsel", "tests")], root_limit: Some(67108864),
               grants: [Foreign("local/app@1/laws/Box")], runs: [])))"#,
    );
    law.write("app/laws.hirsel", "pub opaque type Box {}\n");
    law.write(
        "app/native.hirsel",
        "pub fn straight(f: Foreign[laws.Box]) -> i32\n",
    );
    for file in ["box.wasm", "wasi.hirsel"] {
        law.write(
            &format!("app/{file}"),
            std::fs::read(law.libraries.join("programs/wasm_laws").join(file)).unwrap(),
        );
    }
    law.write(
        "app/tests.hirsel",
        r#"
@test
fn contained(f: Foreign[laws.Box]) -> Result[(), ()] {
    if native.straight(f) == 2000i32 { Ok(()) } else { Error(()) }
}

@test
fn explicit_exec(e: Exec) -> Result[(), ()] { Ok(()) }
"#,
    );
    let image = std::fs::canonicalize("/bin/true").unwrap();
    let pin = hirsel_core_ids::hex::encode(&archive_digest(&std::fs::read(&image).unwrap()));
    let work = law.dir.path();
    law.write("profiles.hcfg", format!(
        r#"exec_v1.Policy(profiles: [("tool", Profile(image: {image:?}, sha256: "{pin}", argv0: "true",
        args: [[]], env: [], dirs: [("work", {work:?})]))])"#
    ));
    let stdout = PackageLaw::pass(law.run(&[
        "test",
        ".",
        "--workspace",
        "--grant",
        "Exec=profiles.hcfg tool",
    ]));
    assert!(
        stdout.contains("pass executed local/app@1/tests/contained"),
        "{stdout}"
    );
    assert!(
        stdout.contains("pass executed local/app@1/tests/explicit_exec"),
        "{stdout}"
    );
}

#[test]
fn foreign_test_bindings_and_host_approvals() {
    use hirsel_pkg::package_content::archive_digest;
    use std::fs;

    let law = PackageLaw::new();
    let target = hirsel_core_driver::host::HOST_TARGET.triple();
    let Link::Driver(cc) = hirsel_core_driver::test_fixtures::test_link() else {
        unreachable!();
    };
    law.write(
        "host/host.c",
        r#"
#ifdef __APPLE__
#define ABI_SECTION "__TEXT,__hirsel_abi"
#else
#define ABI_SECTION ".hirsel_abi"
#endif
#define ABI_TEXT "hgt_read stack () -> i32\n"
static const char abi[sizeof(ABI_TEXT) - 1] __attribute__((used, section(ABI_SECTION))) = ABI_TEXT;
int hgt_read(void) { return 73; }
"#,
    );
    for (program, args) in [
        (
            &cc,
            vec!["-target", target, "-fPIC", "-c", "host.c", "-o", "host.o"],
        ),
        (
            &cc.with_file_name("llvm-ar"),
            vec!["rcs", "host.a", "host.o"],
        ),
    ] {
        let output = Command::new(program)
            .args(args)
            .current_dir(law.path("host"))
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
    }
    let pin =
        hirsel_core_ids::hex::encode(&archive_digest(&fs::read(law.path("host/host.a")).unwrap()));
    law.write(
        "hirsel.hcfg",
        r#"pkg_v1.Workspace(members: ["app", "host"])"#,
    );
    law.manifest(
        "host",
        "fixture.test/host",
        "1.0.0",
        &format!(
            r#"
        sources: [("laws.hirsel", "laws"), ("exports.hirsel", "exports"), ("host.hirsel", "host")],
        dependencies: [],
        foreign: Some([("exports", Native(symbols: "hgt_", archives: [
            ArchiveFile(target: {target:?}, file: "host.a", sha256: {pin:?}),
        ]))]),
    "#
        ),
    );
    law.write("host/laws.hirsel", "pub opaque type Host {}\n");
    law.write(
        "host/exports.hirsel",
        "pub fn read(f: Foreign[laws.Host]) -> i32\n",
    );
    law.write(
        "host/host.hirsel",
        "pub fn probe(f: Foreign[laws.Host]) -> i32 { exports.read(f) }\n",
    );
    law.write("app/laws.hirsel", "pub opaque type Box {}\n");
    law.write(
        "app/native.hirsel",
        "pub fn straight(f: Foreign[laws.Box]) -> i32\n",
    );
    for file in ["box.wasm", "wasi.hirsel"] {
        law.write(
            &format!("app/{file}"),
            fs::read(law.libraries.join("programs/wasm_laws").join(file)).unwrap(),
        );
    }
    law.write(
        "app/tests.hirsel",
        r#"
@test
fn contained(f: Foreign[laws.Box]) -> Result[(), ()] {
    if native.straight(f) == 2000i32 { Ok(()) } else { Error(()) }
}

@test
fn external(f: Foreign[host.laws.Host]) -> Result[(), ()] {
    if host.probe(f) == 73i32 { Ok(()) } else { Error(()) }
}
"#,
    );

    for (name, interface) in [
        ("contained", "local/app@1/laws/Box"),
        ("external", "fixture.test/host@1/laws/Host"),
    ] {
        for binding in [false, true] {
            let grants = if binding {
                format!("Foreign({interface:?})")
            } else {
                String::new()
            };
            law.manifest("app", "local/app", "1.0.0", &format!(r#"
                sources: [("laws.hirsel", "laws"), ("native.hirsel", "native"), ("wasi.hirsel", "wasi")],
                dependencies: [("host", Path(package: "fixture.test/host", major: 1, path: "../host", authority: [Foreign]))],
                foreign: Some([("native", Contained(symbols: "hwl_", file: "box.wasm",
                    sha256: "3114870b9be53676e3e932272e06ba8205f1865da56902d6ff7a37c99b36afc7",
                    imports: Some([("wasi_snapshot_preview1", "wasi")])))]),
                tests: Some(Tests(sources: [("tests.hirsel", "tests")], root_limit: Some(67108864),
                    grants: [{grants}], runs: [])),
            "#));
            for approval in [false, true] {
                let exact = format!("local/app@1/tests/{name}");
                let grant = format!("Foreign={interface}");
                let mut args = vec!["test", "app", "--exact", &exact, "--rerun", "-j1"];
                if approval {
                    args.extend(["--grant", &grant]);
                }
                let (status, out, err) = law.run(&args);
                let accepted = approval || name == "contained" && binding;
                assert_eq!(
                    status,
                    Some(if accepted { 0 } else { 1 }),
                    "{args:?}\n{out}{err}"
                );
                if accepted {
                    assert_eq!(
                        out.lines()
                            .filter(|line| line.starts_with(&format!("pass executed {exact} ")))
                            .count(),
                        1,
                        "{out}{err}"
                    );
                } else {
                    let reason = match (name, binding) {
                        ("contained", _) => "missing test binding",
                        (_, true) => "the test configuration binds this external native interface",
                        (_, false) => "needs a test binding and explicit host approval",
                    };
                    assert!(
                        out.contains(&format!("not granted: Foreign[{interface}]")),
                        "{out}{err}"
                    );
                    assert!(
                        out.contains(reason) && out.contains(&format!("--grant {grant}")),
                        "{out}{err}"
                    );
                }
            }
        }
    }
}
