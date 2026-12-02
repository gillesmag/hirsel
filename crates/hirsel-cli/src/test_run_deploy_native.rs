fn operator_state() -> (tempfile::TempDir, PathBuf, PathBuf) {
    use crate::launcher::{admit, private_dir};
    use std::os::unix::fs::PermissionsExt;

    let parent = std::env::var_os("HIRSEL_OPERATOR_TEST_ROOT").unwrap_or_else(|| "/tmp".into());
    let root = tempfile::tempdir_in(parent).unwrap();
    let base = root.path().canonicalize().unwrap();
    std::fs::set_permissions(&base, std::fs::Permissions::from_mode(0o700)).unwrap();
    let state = private_dir(base.join("state")).unwrap();
    admit::write_envelope(
        &state,
        &hirsel_core_driver::code_admission::limits::control_limits(),
        Default::default(),
    )
    .unwrap();
    let pin = base.join("job-context.hcfg");
    std::fs::write(
        &pin,
        format!(
            "user_v1.Config(contexts: [(\"job\", Host(state: {:?}, catalog_id: \"00000000000000000000000000000001\", principal: Uid({})))], default_context: Some(\"job\"), routes: [])",
            state,
            crate::operator::operator_uid()
        ),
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
            ("", false, format!("the recipe grants {GRANT}")),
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
            assert_eq!(payload["error"]["detail"], reason);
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
                hirsel_compiler_id::IDENTITY,
                &mut peer,
                &limits,
                deadline,
                &NativeSemantics,
                true,
                Some(&approved),
                None,
                None,
                None,
                &Default::default(),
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
    let json: serde_json::Value = serde_json::from_str(&stdout).unwrap();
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
    assert_eq!(
        envelope["error"]["detail"],
        "the recipe grants Exec=profiles.hcfg git"
    );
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
        result["error"]["detail"]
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
