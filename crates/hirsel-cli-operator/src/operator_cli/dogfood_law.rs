//! Deploy source, local plan, front and observer regressions.

use crate::operator_cli::{
    finite::{Envelope, Failure},
    submit,
};

fn offline_fixture(
    root: &std::path::Path,
    store: &hirsel_core_driver::code_store::CodeStore,
) -> (String, String) {
    use hirsel_core_driver::code_admission::ObjectKind;
    use hirsel_core_ids::{ContentHash, DefPath};
    use hirsel_core_ir::{
        Identity,
        release_recipe::{Backend, Export, Launch, Recipe, Serve},
    };

    let recipe = Recipe {
        exports: vec![Export::serve(
            Identity::plain(DefPath::from_full("app@1/main/main").unwrap()),
            ContentHash::default(),
            ContentHash::default(),
            Serve::Program,
        )],
        groups: vec![],
        inline_groups: vec![],
        packs: vec![],
        bodies: vec![],
        sources: Vec::new(),
        values: vec![],
        foreign_modules: vec![],
        foreign_archives: vec![],
        root_reaches_native: false,
        opaque_spawns: vec![],
        toolchain: vec![],
        prepared: vec![],
        launch: Launch {
            backend: Backend::Cranelift,
            target: hirsel_core_driver::host::HOST_TARGET.triple().into(),
            root_limit: 1,
            n_place: 1,
            exit_status: false,
            accepts_place_links: false,
            sizing: None,
            grants: vec![],
        },
    };
    let recipe = store
        .put(ObjectKind::Recipe, &recipe.encode())
        .unwrap()
        .hash
        .to_string();
    let stack = write_offline_manifest(root, &recipe);
    (recipe, stack)
}

fn write_offline_manifest(root: &std::path::Path, recipe: &str) -> String {
    let package = r#"Package(
        name: "local/app", version: "1.0.0", min_hirsel: "0.4.4", charge: ChargeV1,
        sources: [], dependencies: [], program: Some(Program(grants: Some([Clock]))),
        deploy: Some(Deploy(places: [], serve: Some([Http(["*.example.test", "app.example.test"])]))),
    )"#;
    let stack = format!(
        r#"pkg_v1.Stack(members: [("app", StackMember(
        role: Root, recipe: Some("{recipe}"), trusted: Some(true), package: {package},
    ))])"#
    );
    std::fs::write(root.join("stack.hcfg"), &stack).unwrap();
    std::fs::write(root.join("hirsel.hcfg"), format!("pkg_v1.{package}")).unwrap();
    stack
}

fn offline_deploy(args: &[&str]) -> Result<Envelope, Failure> {
    use hirsel_cli_args::{Action, Invocation, parse};
    let Action::Invoke(Invocation::Deploy(req)) = parse(
        ["deploy", "--plan", "--offline"]
            .into_iter()
            .chain(args.iter().copied())
            .map(str::to_owned),
    )
    .unwrap() else {
        panic!("expected deploy")
    };
    let mut env = Envelope::read("deploy");
    submit::submit_for_test(req, &mut env)?;
    Ok(env)
}

#[test]
fn dogfood_stack_source_preserves_attested_member() {
    use hirsel_core_driver::code_store::CodeStore;
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().to_str().unwrap();
    let (recipe, _) = offline_fixture(temp.path(), &CodeStore::new(temp.path().join("code")));
    let code = temp.path().join("code");
    let env = offline_deploy(&[
        "stack.hcfg",
        "--source",
        path,
        "--code-store",
        code.to_str().unwrap(),
    ])
    .unwrap();
    let app = &env.result_ref()["roots"][0];
    assert_eq!(app["recipe"], recipe);
    assert_eq!(app["recipe_resolved"], true);

    let source = offline_deploy(&["--source", path]).unwrap();
    assert_eq!(source.result_ref()["create"]["name"], "app");
    let err = offline_deploy(&["--source", path, "--code-store", code.to_str().unwrap()]);
    assert_eq!(err.err().unwrap().field(), Some("code-store"));
}

#[test]
fn dogfood_offline_resolves_default_store_and_names_missing_recipe() {
    use hirsel_core_driver::{
        Driver, Link, Meter, NativeOptions, code_store::CodeStore, host::HOST_TARGET,
        test_fixtures::source_request,
    };
    const FIXTURE: &str = "HIRSEL_TEST_OFFLINE_COMPILER_STORE";
    let Some(path) = std::env::var_os(FIXTURE) else {
        let temp = tempfile::tempdir().unwrap();
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "operator_cli::deploy_ergonomics_law::dogfood::dogfood_offline_resolves_default_store_and_names_missing_recipe"])
            .env(FIXTURE, temp.path())
            .env("HIRSEL_CACHE_DIR", temp.path().join("compiler"))
            .env("XDG_CONFIG_HOME", temp.path().join("config"))
            .output().unwrap();
        assert!(
            output.status.success() && String::from_utf8_lossy(&output.stdout).contains("1 passed"),
            "{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        return;
    };
    let root = std::path::PathBuf::from(path);
    let compiler = root.join("compiler");
    let (loose, _) = offline_fixture(&root, &CodeStore::new(compiler.join("code-store")));
    let path = root.join("stack.hcfg");
    let env = offline_deploy(&[path.to_str().unwrap()]).unwrap();
    assert_eq!(
        env.result_ref()["roots"][0]["recipe_resolved"],
        true,
        "{}",
        env.result_ref()
    );
    assert_eq!(env.result_ref()["roots"][0]["recipe"], loose);

    let identity = hirsel_compiler_id::IDENTITY;
    let options = NativeOptions::development(
        identity,
        HOST_TARGET.triple().into(),
        root.join("runtime.a"),
        Link::Driver(root.join("linker")),
        root.join("program"),
        compiler.clone(),
    );
    let inputs = hirsel_driver_fixtures::native_source_inputs(
        "pub fn main() -> Result[(), Exit] { Ok(()) }",
        &root,
    );
    let request = source_request(inputs, &root);
    let entry = request.entry.clone().unwrap();
    let mut driver = Driver::new(identity);
    let checked = driver.check(request, &mut Meter::new(false)).unwrap();
    assert!(checked.accepted(), "{:?}", checked.diagnostics);
    let reached = checked.reachable_recipe(&entry, &options).unwrap();
    let store = CodeStore::cache(&compiler).unwrap();
    let recipe = checked
        .publish_release(&entry, &reached, &options, &store, 0)
        .unwrap()
        .root()
        .to_string();
    let stack = write_offline_manifest(&root, &recipe);
    let env = offline_deploy(&["stack.hcfg", "--source", root.to_str().unwrap()]).unwrap();
    assert_eq!(
        env.result_ref()["roots"][0]["recipe_resolved"],
        true,
        "{}",
        env.result_ref()
    );
    assert_eq!(env.result_ref()["roots"][0]["recipe"], recipe);

    let absent = "f1".repeat(32);
    std::fs::write(&path, stack.replace(&recipe, &absent)).unwrap();
    let env = offline_deploy(&[path.to_str().unwrap()]).unwrap();
    let app = &env.result_ref()["roots"][0];
    assert_eq!(app["recipe_resolved"], false);
    let detail = app["recipe_unresolved"].as_str().unwrap();
    assert!(
        detail.contains(&absent) && detail.contains("--code-store DIR"),
        "{detail}"
    );
}

#[test]
fn dogfood_wildcard_fronts_keep_only_literal_origin_arguments() {
    let temp = tempfile::tempdir().unwrap();
    write_offline_manifest(temp.path(), &"11".repeat(32));
    let env = offline_deploy(&[temp.path().join("hirsel.hcfg").to_str().unwrap()]).unwrap();
    let create = &env.result_ref()["create"];
    assert_eq!(
        create["args"],
        serde_json::json!([
            "--origin",
            "https://app.example.test",
            "--origin",
            "{origin}"
        ])
    );
    assert_eq!(
        create["fronts"][0]["names"][0],
        serde_json::json!({"name": "*.example.test", "challenge": "dns-01"})
    );
}

#[test]
fn deploy_already_at_single_and_mixed_stack() {
    use crate::{
        launcher::session::{Attempt, Group, Wire},
        operator::*,
    };
    use hirsel_cli_args::{Action, Invocation, parse};
    use hirsel_core_driver::{code_admission::ObjectKind, code_store::CodeStore};
    use hirsel_core_ids::{ContentHash, DefPath, hex};
    use hirsel_core_ir::{
        Identity,
        release_recipe::{Backend, Export, Launch, Recipe, Serve},
    };
    use std::{
        fs,
        io::{Read, Write},
        os::unix::{
            fs::PermissionsExt,
            net::{UnixListener, UnixStream},
        },
        thread,
        time::Duration,
    };

    let authority: u128 = 0x22223333444455556666777788889999;
    let hi = (authority >> 64) as u64;
    let lo = authority as u64;

    let temp = crate::operator_cli::test_root::operator_test_root();
    let root = temp.path().to_owned();

    let state = root.join("state");
    fs::create_dir_all(&state).unwrap();
    fs::set_permissions(&state, fs::Permissions::from_mode(0o700)).unwrap();
    crate::launcher::admit::write_envelope(
        &state,
        &hirsel_core_driver::code_admission::limits::control_limits(),
        Default::default(),
    )
    .unwrap();
    let (limits, policy) = crate::launcher::admit::read_envelope(&state).unwrap();
    let bounds = super::super::bounds::to_wire(&limits, policy, &state).unwrap();

    let code_dir = root.join("code-store");
    let store = CodeStore::new(&code_dir);
    let make_recipe = |name: &str| {
        let recipe = Recipe {
            exports: vec![Export::serve(
                Identity::plain(DefPath::from_full(name).unwrap()),
                ContentHash::default(),
                ContentHash::default(),
                Serve::Program,
            )],
            groups: vec![],
            inline_groups: vec![],
            packs: vec![],
            bodies: vec![],
            sources: Vec::new(),
            values: vec![],
            foreign_modules: vec![],
            foreign_archives: vec![],
            root_reaches_native: false,
            opaque_spawns: vec![],
            toolchain: vec![],
            prepared: vec![],
            launch: Launch {
                backend: Backend::Cranelift,
                target: bounds.target.clone(),
                root_limit: 1,
                n_place: 1,
                exit_status: false,
                accepts_place_links: false,
                sizing: None,
                grants: vec![],
            },
        };
        store
            .put(ObjectKind::Recipe, &recipe.encode())
            .unwrap()
            .hash
    };
    let hub_hash = make_recipe("hub@1/main/main");
    let int_hash = make_recipe("integrations@1/main/main");
    let hub_hex = hub_hash.to_string();
    let int_hex = int_hash.to_string();

    let single_manifest = root.join("single.hcfg");
    fs::write(
        &single_manifest,
        r#"pkg_v1.Package(
    name: "local/cenote-hub",
    version: "1.0.0",
    min_hirsel: "0.4.4",
    charge: ChargeV1,
    sources: [],
    dependencies: [],
    program: Some(Program(grants: Some([Clock]))),
    deploy: Some(Deploy(places: [])),
)"#,
    )
    .unwrap();

    let stack_manifest = root.join("stack.hcfg");
    let open =
        r#"Class(param: "apps", code: Published("app-policy", 8), children: 4, retire: Keep)"#;
    let fixed = r#"Class(param: "apps", code: Pinned("app-policy"), children: 4, retire: Keep)"#;
    let package_root = "be".repeat(32);
    let stack_source = format!(
        r#"pkg_v1.Stack(
    members: [
        ("cenote-hub", StackMember(
            role: Root,
            recipe: Some("{hub_hex}"),
            trusted: Some(true),
            package: Package(
                name: "local/cenote-hub",
                version: "1.0.0",
                min_hirsel: "0.4.4",
                charge: ChargeV1,
                sources: [],
                dependencies: [],
                program: Some(Program(grants: Some([Clock]))),
                deploy: Some(Deploy(places: [{open}])),
            ),
        )),
        ("cenote-integrations", StackMember(
            role: Root,
            recipe: Some("{int_hex}"),
            trusted: Some(true),
            package: Package(
                name: "local/cenote-integrations",
                version: "1.0.0",
                min_hirsel: "0.4.4",
                charge: ChargeV1,
                sources: [],
                dependencies: [],
                program: Some(Program(grants: Some([Clock]))),
                deploy: Some(Deploy(places: [])),
            ),
        )),
        ("app-policy", StackMember(
            role: Template,
            package: Package(
                name: "local/app-policy",
                version: "1.0.0",
                min_hirsel: "0.4.4",
                charge: ChargeV1,
                sources: [],
                dependencies: [("lib", Published(package: "local/lib", major: 1,
                    root: "sha256:{package_root}", locator: Store, authority: []))],
                program: Some(Program(grants: Some([Clock, Random, Tasks]))),
                deploy: Some(Deploy(places: [])),
            ),
        )),
    ],
)"#
    );
    fs::write(&stack_manifest, &stack_source).unwrap();
    let plan = |path: &std::path::Path| {
        offline_deploy(&[
            path.to_str().unwrap(),
            "--code-store",
            code_dir.to_str().unwrap(),
        ])
    };
    let planned = plan(&stack_manifest).unwrap().inner.result.unwrap();
    let hub = &planned["roots"][0];
    assert_eq!(hub["recipe"], hub_hex);
    assert_eq!(hub["recipe_resolved"], true);
    assert_eq!(
        hub["create"]["places"][0]["code"]["published"]["package_roots"],
        serde_json::json!([package_root])
    );
    assert_eq!(
        hub["create"]["places"][0]["code"]["pinned"],
        serde_json::Value::Null
    );

    let invalid_root_manifest = root.join("invalid-root.hcfg");
    fs::write(
        &invalid_root_manifest,
        stack_source.replace(&package_root, &"zz".repeat(32)),
    )
    .unwrap();
    let refusal = plan(&invalid_root_manifest).err().unwrap();
    assert_eq!(refusal.field(), Some("manifest"));
    assert!(refusal.to_string().contains("invalid pinned package root"));

    let fixed_manifest = root.join("fixed.hcfg");
    let fixed_source = stack_source.replace(open, fixed);
    fs::write(&fixed_manifest, &fixed_source).unwrap();
    let refusal = plan(&fixed_manifest).err().unwrap();
    assert_eq!(refusal.field(), Some("manifest"));
    assert!(
        refusal
            .to_string()
            .contains("app-policy requires an attested recipe")
    );

    let missing_digest = "ef".repeat(32);
    fs::write(
        &fixed_manifest,
        fixed_source.replace(
            "role: Template,",
            &format!(r#"role: Template, recipe: Some("{missing_digest}"),"#),
        ),
    )
    .unwrap();
    let refusal = plan(&fixed_manifest).err().unwrap();
    assert_eq!(refusal.field(), Some("template"));
    assert!(refusal.to_string().contains("Places `apps`"));

    let sock_path = state.join("operator.sock");
    let listener = UnixListener::bind(&sock_path).unwrap();
    fs::set_permissions(&sock_path, fs::Permissions::from_mode(0o600)).unwrap();
    let pin = root.join("contexts.json");
    fs::write(
        &pin,
        serde_json::json!({
            "active": "test",
            "entries": {
                "test": {
                    "kind": "local",
                    "state": state,
                    "authority": format!("{authority:032x}"),
                }
            }
        })
        .to_string(),
    )
    .unwrap();
    fs::set_permissions(&pin, fs::Permissions::from_mode(0o600)).unwrap();

    fn read_ask(socket: &mut UnixStream) -> Ask {
        let mut size = [0u8; 4];
        socket.read_exact(&mut size).unwrap();
        let mut body = vec![0u8; u32::from_le_bytes(size) as usize];
        socket.read_exact(&mut body).unwrap();
        Ask::decode(&body).unwrap()
    }
    fn write_ans(socket: &mut UnixStream, ans: Answer) {
        let bytes = ans.encode();
        socket
            .write_all(&(bytes.len() as u32).to_le_bytes())
            .unwrap();
        socket.write_all(&bytes).unwrap();
    }
    let accept_pinned = move |listener: &UnixListener| -> (UnixStream, Ask) {
        let (mut socket, _) = listener.accept().unwrap();
        assert_eq!(read_ask(&mut socket), Ask::Identify);
        write_ans(&mut socket, Answer::Catalog(hi, lo));
        let Ask::Pinned(got_hi, got_lo, inner) = read_ask(&mut socket) else {
            panic!("expected Pinned");
        };
        assert_eq!((got_hi, got_lo), (hi, lo));
        (socket, Ask::decode(&inner).unwrap())
    };
    let existing_precondition = |name: &str, generation: u64| Precondition {
        name: name.into(),
        generation,
        predecessor: Some(1),
        assembly: vec![0x11; 32],
        store_id: None,
        policy_digest: vec![0x22; 32],
    };

    let hub_digest = vec![0xaa; 32];
    let stack_digest = vec![0xbb; 32];
    let hub_hash_bytes = hub_hash.0.to_vec();
    let int_hash_bytes = int_hash.0.to_vec();
    let hub_digest_server = hub_digest.clone();
    let stack_digest_server = stack_digest.clone();

    let server = thread::spawn(move || {
        // --- Case 1: Single-group deploy --wait --approve all -> Answer::AlreadyAt ---
        let (mut s, req) = accept_pinned(&listener);
        assert_eq!(req, Ask::ObserveGroup("cenote-hub".into()));
        write_ans(
            &mut s,
            Answer::Precondition(existing_precondition("cenote-hub", 4)),
        );
        drop(s);

        let (mut s, req) = accept_pinned(&listener);
        assert!(matches!(req, Ask::Begin(..)), "expected Begin, got {req:?}");
        write_ans(
            &mut s,
            Answer::AlreadyAt {
                recipe: hub_hash_bytes.clone(),
                desired_digest: hub_digest_server.clone(),
            },
        );
        drop(s);

        // --- Case 2: Mixed multi-member stack (cenote-hub AlreadyAt, cenote-integrations Installed) ---
        let (mut s, req) = accept_pinned(&listener);
        assert_eq!(req, Ask::ObserveGroup("cenote-hub".into()));
        write_ans(
            &mut s,
            Answer::Precondition(existing_precondition("cenote-hub", 4)),
        );
        drop(s);

        let (mut s, req) = accept_pinned(&listener);
        assert_eq!(req, Ask::ObserveGroup("cenote-integrations".into()));
        write_ans(
            &mut s,
            Answer::Precondition(existing_precondition("cenote-integrations", 5)),
        );
        drop(s);

        let (mut s, req) = accept_pinned(&listener);
        let Ask::StackSave(plan) = req else {
            panic!("expected StackSave, got {req:?}");
        };
        let rev_hash = vec![0x55; 32];
        let receipts: Vec<StackReceipt> = plan
            .roots
            .iter()
            .map(|r| {
                let Ask::Begin(id, subject, BeginInput::Attested(recipe), _, _, registration, _) =
                    Ask::decode(&r.begin).unwrap()
                else {
                    panic!("expected an attested root");
                };
                if subject.name == "cenote-hub" {
                    assert_eq!(recipe, hub_hash_bytes);
                    let [class] = registration.classes.as_slice() else {
                        panic!("expected one class on the Hub");
                    };
                    assert_eq!(class.param, "apps");
                    assert_eq!(class.code, Code::Published(vec![[0xbe; 32]], 8));
                    assert_eq!(
                        class.ceiling.lines().collect::<Vec<_>>(),
                        ["Clock", "Random", "Tasks"]
                    );
                }
                StackReceipt {
                    name: subject.name,
                    request: id,
                    intent_digest: r.intent_digest.clone(),
                    held_digest: None,
                    approved_digest: None,
                    phase: None,
                    predecessor: None,
                    candidate: None,
                    selected: None,
                    readiness: StackReadiness::StackReady,
                    blocked: vec![],
                    job: None,
                    dispatch_failure: None,
                }
            })
            .collect();
        write_ans(&mut s, Answer::StackSaved(rev_hash.clone()));
        drop(s);

        let (mut s, req) = accept_pinned(&listener);
        assert_eq!(req, Ask::StackStatus(rev_hash.clone()));
        write_ans(&mut s, Answer::StackStatus(rev_hash, true, receipts));
        drop(s);

        // Member 1: cenote-hub -> AlreadyAt
        let (mut s, req) = accept_pinned(&listener);
        assert!(matches!(req, Ask::Begin(..)));
        write_ans(
            &mut s,
            Answer::AlreadyAt {
                recipe: hub_hash_bytes.clone(),
                desired_digest: hub_digest_server.clone(),
            },
        );
        drop(s);

        // Member 2: cenote-integrations -> Installed
        let (mut s, req) = accept_pinned(&listener);
        let Ask::Begin(int_id, ..) = req else {
            panic!("expected Begin for cenote-integrations");
        };
        for lo in 1..=4 {
            write_ans(
                &mut s,
                Answer::State(
                    int_id.clone(),
                    Principal::Uid(operator_uid()),
                    Group {
                        name: "cenote-integrations".into(),
                        incarnation: 5,
                    },
                    Input::Attested(int_hash_bytes.clone()),
                    Phase::Assembling(Attempt { hi: 0, lo }),
                ),
            );
            thread::sleep(Duration::from_millis(200));
        }
        write_ans(
            &mut s,
            Answer::State(
                int_id,
                Principal::Uid(operator_uid()),
                Group {
                    name: "cenote-integrations".into(),
                    incarnation: 5,
                },
                Input::Attested(int_hash_bytes.clone()),
                Phase::Installed(
                    2,
                    vec![0x99; 32],
                    Report {
                        pause: Pause::NotStarted,
                        fetch_ns: None,
                        assemble_ns: None,
                        preview: Preview::default(),
                    },
                ),
            ),
        );
        drop(s);

        // --- Case 3: Repeated identical stack -> StackSave answers AlreadyAt directly ---
        let (mut s, req) = accept_pinned(&listener);
        assert_eq!(req, Ask::ObserveGroup("cenote-hub".into()));
        write_ans(
            &mut s,
            Answer::Precondition(existing_precondition("cenote-hub", 4)),
        );
        drop(s);

        let (mut s, req) = accept_pinned(&listener);
        assert_eq!(req, Ask::ObserveGroup("cenote-integrations".into()));
        write_ans(
            &mut s,
            Answer::Precondition(existing_precondition("cenote-integrations", 5)),
        );
        drop(s);

        let (mut s, req) = accept_pinned(&listener);
        let Ask::StackSave(plan) = req else {
            panic!("expected StackSave")
        };
        for (root, expected) in plan.roots.iter().zip([&hub_hash_bytes, &int_hash_bytes]) {
            let Ask::Begin(_, _, BeginInput::Attested(recipe), ..) =
                Ask::decode(&root.begin).unwrap()
            else {
                panic!("expected an attested member");
            };
            assert_eq!(&recipe, expected);
        }
        write_ans(
            &mut s,
            Answer::AlreadyAt {
                recipe: vec![],
                desired_digest: stack_digest_server,
            },
        );
        drop(s);

        // Case 4: a host can leave its socket open while an assembly stalls.
        let (mut s, req) = accept_pinned(&listener);
        assert_eq!(req, Ask::ObserveGroup("cenote-hub".into()));
        write_ans(
            &mut s,
            Answer::Precondition(existing_precondition("cenote-hub", 4)),
        );
        drop(s);
        let (mut s, req) = accept_pinned(&listener);
        let Ask::Begin(id, ..) = req else {
            panic!("expected Begin")
        };
        write_ans(
            &mut s,
            Answer::State(
                id,
                Principal::Uid(operator_uid()),
                Group {
                    name: "cenote-hub".into(),
                    incarnation: 4,
                },
                Input::Attested(hub_hash_bytes),
                Phase::Assembling(Attempt { hi: 0, lo: 1 }),
            ),
        );
        s.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        assert_eq!(
            s.read(&mut [0]).unwrap(),
            0,
            "observer should detach from silent host"
        );
        drop(s);
    });

    // Run Case 1: single-group deploy --wait --approve all --json
    let Action::Invoke(Invocation::Deploy(req)) = parse(
        [
            "deploy",
            single_manifest.to_str().unwrap(),
            "--recipe",
            &hub_hex,
            "--code-store",
            code_dir.to_str().unwrap(),
            "--context",
            pin.to_str().unwrap(),
            "--wait",
            "--approve",
            "all",
            "--json",
        ]
        .map(str::to_owned),
    )
    .unwrap() else {
        panic!("expected deploy");
    };
    let mut env = Envelope::read("deploy");
    env.contract = crate::operator_cli::finite::ContractMode::Submit;
    submit::submit_for_test(req, &mut env).unwrap();
    assert_eq!(env.exit, 0);
    assert_eq!(env.outcome.kind, "AlreadyAt");
    assert_eq!(
        env.outcome.effect,
        crate::operator_cli::finite::Effect::None
    );
    assert_eq!(env.target.as_ref().unwrap()["group"], "cenote-hub");
    assert_eq!(env.target.as_ref().unwrap()["incarnation"], "4");
    assert_eq!(env.result_ref()["already_at"], true);
    assert_eq!(env.result_ref()["recipe"], hub_hex);
    assert_eq!(env.result_ref()["desired_digest"], hex::encode(&hub_digest));
    assert!(
        env.text
            .iter()
            .any(|line| line.contains("already at") && line.contains(&hub_hex)),
        "missing human-readable already at line: {:?}",
        env.text
    );

    // Each assembly attempt makes progress within 500 ms, but total assembly exceeds it.
    let Action::Invoke(Invocation::Deploy(req)) = parse(
        [
            "deploy",
            stack_manifest.to_str().unwrap(),
            "--code-store",
            code_dir.to_str().unwrap(),
            "--context",
            pin.to_str().unwrap(),
            "--wait=500ms",
            "--json",
        ]
        .map(str::to_owned),
    )
    .unwrap() else {
        panic!("expected deploy");
    };
    let mut env = Envelope::read("deploy");
    env.contract = crate::operator_cli::finite::ContractMode::Submit;
    submit::submit_for_test(req, &mut env).unwrap();
    assert_eq!(env.exit, 0);
    assert_eq!(env.outcome.kind, "StackSaved");
    let roots = env.result_ref()["roots"].as_array().unwrap();
    assert_eq!(roots.len(), 2);
    assert_eq!(roots[0]["group"], "cenote-hub");
    assert_eq!(roots[0]["outcome"]["kind"], "AlreadyAt");
    assert_eq!(roots[0]["result"]["recipe"], hub_hex);
    assert_eq!(roots[1]["group"], "cenote-integrations");
    assert_eq!(roots[1]["outcome"]["kind"], "Completed");
    assert!(
        env.text
            .iter()
            .any(|line| line.contains("cenote-hub") && line.contains("already at")),
        "missing stack member already at text: {:?}",
        env.text
    );

    // Run Case 3: repeated identical stack deploy --wait --json -> StackSave returns AlreadyAt
    let Action::Invoke(Invocation::Deploy(req)) = parse(
        [
            "deploy",
            "stack.hcfg",
            "--source",
            root.to_str().unwrap(),
            "--code-store",
            code_dir.to_str().unwrap(),
            "--context",
            pin.to_str().unwrap(),
            "--wait",
            "--json",
        ]
        .map(str::to_owned),
    )
    .unwrap() else {
        panic!("expected deploy");
    };
    let mut env = Envelope::read("deploy");
    env.contract = crate::operator_cli::finite::ContractMode::Submit;
    submit::submit_for_test(req, &mut env).unwrap();
    assert_eq!(env.exit, 0);
    assert_eq!(env.outcome.kind, "AlreadyAt");
    assert_eq!(
        env.outcome.effect,
        crate::operator_cli::finite::Effect::None
    );
    assert_eq!(env.result_ref()["already_at"], true);
    assert_eq!(
        env.result_ref()["desired_digest"],
        hex::encode(&stack_digest)
    );
    let roots = env.result_ref()["roots"].as_array().unwrap();
    assert_eq!(roots.len(), 2);
    assert_eq!(roots[0]["outcome"]["kind"], "AlreadyAt");
    assert_eq!(roots[1]["outcome"]["kind"], "AlreadyAt");

    let Action::Invoke(Invocation::Deploy(req)) = parse(
        [
            "deploy",
            single_manifest.to_str().unwrap(),
            "--recipe",
            &hub_hex,
            "--code-store",
            code_dir.to_str().unwrap(),
            "--context",
            pin.to_str().unwrap(),
            "--wait=500ms",
            "--json",
        ]
        .map(str::to_owned),
    )
    .unwrap() else {
        panic!("expected deploy")
    };
    let mut env = Envelope::read("deploy");
    let failure = submit::submit_for_test(req, &mut env).unwrap_err();
    assert_eq!(env.result_ref()["phase"], "assembling");
    env.fail(failure);
    assert_eq!(env.exit, 75);
    assert_eq!(
        env.outcome.effect,
        crate::operator_cli::finite::Effect::Possible
    );
    assert_eq!(
        serde_json::to_value(&env.error).unwrap()["code"],
        "deadline"
    );

    server.join().unwrap();
}

#[path = "stack_frame_law.rs"]
mod stack_frame;

#[test]
fn pinned_and_published_classes_lower_the_same_valued_ceiling() {
    use crate::operator_cli::{config, preview};

    let temp = tempfile::tempdir().unwrap();
    let manifest = temp.path().join("hirsel.hcfg");
    let recipe = "a".repeat(64);
    let grants = r#"Foreign("local/child@1/native/Interface"),
        Exec(policy: "exec.hcfg", profiles: ["worker"]),
        Secret(parameter: "token", source: Sealed("api"), policy: "tls_send(api.example.test)"),
        Cred(parameter: "bucket", source: "sealed:bucket_api", policy: "mac"),
        Net(Connect(cidr: "0.0.0.0/0", first_port: 443, last_port: 443, public_only: Some(true)))"#;
    let write = |grants, room| {
        std::fs::write(
            &manifest,
            format!(
                r#"pkg_v1.Stack(members: [
    ("hub", StackMember(role: Root, recipe: Some("{recipe}"), package: Package(
        name: "local/hub", version: "1.0.0", min_hirsel: "0.4.4", charge: ChargeV1,
        sources: [], dependencies: [], program: Some(Program()),
        deploy: Some(Deploy(places: [
            Class(param: "fixed", code: Pinned("child"), children: 1, retire: Delete, {room}),
            Class(param: "apps", code: Published("child", 2), children: 1, retire: Delete,
                  origin: Some(Suffix("*.apps.example")), {room}),
        ])),
    ))),
    ("child", StackMember(role: Template, recipe: Some("{recipe}"), package: Package(
        name: "local/child", version: "1.0.0", min_hirsel: "0.4.4", charge: ChargeV1,
        sources: [], dependencies: [],
        program: Some(Program({grants})), deploy: Some(Deploy(places: [])),
    ))),
])"#
            ),
        )
        .unwrap();
    };
    write(format!("grants: Some([{grants}])"), "");
    let plan = config::group(&manifest, Some("hub"), &[]).unwrap();
    let [pinned, published] = plan.registration.classes.as_slice() else {
        panic!("expected both classes");
    };
    let pinned = preview::class_json(pinned, "t", "hub", false);
    let published = preview::class_json(published, "t", "hub", false);
    assert_eq!(pinned["ceiling"], published["ceiling"]);
    assert_eq!(pinned["warnings"], published["warnings"]);
    assert_eq!(published["origin"], "*.apps.example");
    let shown = published.to_string();
    for line in [
        "Foreign",
        "Exec",
        "Secret",
        "Cred",
        "Connect 0.0.0.0/0 443-443 public",
        "HOST: this code can act as this host's operator",
        "peer can echo",
    ] {
        assert!(shown.contains(line), "missing {line}: {shown}");
    }

    write(
        format!("grants: Some([{grants}])"),
        r#"room: Some(Pool("shared"))"#,
    );
    let refusal = config::group(&manifest, Some("hub"), &[]).err().unwrap();
    assert!(refusal.to_string().contains("requires room: Process"));

    write(r#"grants: Some([Secret(parameter: "tls", source: Sealed("api"), policy: "tls_serve"), Cred(parameter: "aws", source: "sealed:app", policy: "kdf"), Net(Connect(cidr: "127.0.0.1/32", first_port: 443, last_port: 443))])"#.into(), "");
    let plan = config::group(&manifest, Some("hub"), &[]).unwrap();
    let rooms = plan
        .registration
        .classes
        .iter()
        .map(|class| preview::class_json(class, "", "hub", false)["room"].clone())
        .collect::<Vec<_>>();
    assert_eq!(
        rooms,
        [
            serde_json::json!({"pool":"hub"}),
            serde_json::json!({"pool":"hub/apps"})
        ]
    );

    write(String::new(), r#"room: Some(Pool("shared"))"#);
    let plan = config::group(&manifest, Some("hub"), &[]).unwrap();
    for class in &plan.registration.classes {
        let preview = preview::class_json(class, "t", "hub", false);
        assert_eq!(preview["ceiling"], serde_json::json!([]));
        assert!(
            preview
                .to_string()
                .contains("every class that runs in pool `shared` share a PID")
        );
    }
}
