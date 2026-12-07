//! The operator grammar used by automation and by the generated command inventory.
#[test]
fn submit_and_decide_commands() {
    let operation = format!("host/{:032x}/{:032x}", 1, 2);
    let recipe = "ab".repeat(32);
    let accepts =
        |args: &[&str]| hirsel_cli_args::parse(args.iter().map(|word| word.to_string())).is_ok();
    for args in [
        vec!["deploy", "--recipe", &recipe, "--plan"],
        vec!["deploy", "deploy/stack.hcfg", "--plan", "--offline"],
        vec!["deploy", "member", "--source", "root", "--wait=5s"],
        vec!["op", "decide", &operation, "--decision", "-"],
        vec!["op", "get", &operation, "--wait"],
    ] {
        assert!(accepts(&args), "{args:?}");
    }
    for args in [
        vec!["register"],
        vec!["decide"],
        vec!["deploy", "--status", &operation],
        vec!["deploy", "--approve-grant", "+Clock"],
        vec!["deploy", "--held", "cancel"],
        vec!["deploy", "--held-entry", "entry=release"],
        vec!["deploy", "--approve-display", &recipe],
        vec!["deploy", "--approve-migration", &recipe],
    ] {
        assert!(!accepts(&args), "{args:?}");
    }
}

#[test]
fn terminal_and_document_choose_identical_wire_bytes() {
    use super::{config, decision};
    use crate::{
        launcher::session::{Grants, Wire},
        operator::*,
    };
    use std::{
        fs::File,
        io::{self, Write},
        thread,
    };
    let operation = vec![0x42; 16];
    let plan = DeployPlan {
        recovery: None,
        domain: "hirsel.host.deploy.plan.v2".into(),
        authority: CatalogStore { hi: 1, lo: 2 },
        request: operation.clone(),
        intent_digest: vec![3; 32],
        desired_digest: Some(vec![5; 32]),
        input_digest: vec![4; 32],
        create: None,
        entries: Some(vec![]),
        incarnation: Some(7),
        subject: Precondition {
            name: "orders".into(),
            generation: 7,
            predecessor: Some(1),
            assembly: vec![],
            store_id: None,
            policy_digest: vec![],
        },
        facts: Decision {
            gate_toolchain: None,
            tree: None,
            root: None,
            stage: DecisionStage::Prepared,
            grants: Grants::default(),
            approvals: None,
            migration: None,
            triggers: TriggerReport {
                unmatched: vec![],
                rows: vec![TriggerLine {
                    class: 1,
                    kind: 1,
                    path: b"orders/send".to_vec(),
                    schema: vec![5; 32],
                    hold: Some(HeldBy::Cut),
                    fate: None,
                    count: 1,
                    earliest_due: 1,
                }],
            },
            classes: vec![],
            sizing: None,
        },
    };
    let hash = [0x56; 32];
    let (master, slave) = hirsel_driver_fixtures::pty();
    let mut master = File::from(master);
    master.write_all(b"approve\neach\ncancel\n").unwrap();
    let entered = thread::scope(|scope| {
        let mut terminal = File::from(slave);
        let mut reader = io::BufReader::new(terminal.try_clone().unwrap());
        let drain = scope.spawn(move || {
            if let Err(error) = io::copy(&mut master, &mut io::sink()) {
                // Linux reports EIO when the last slave closes.
                assert_eq!(error.raw_os_error(), Some(libc::EIO), "{error}");
            }
        });
        let entered = decision::interactive(&plan, &hash, &mut reader, &mut terminal);
        drop(reader);
        drop(terminal);
        drain.join().unwrap();
        entered
    })
    .ok()
    .unwrap();
    let file = format!(
        "host_v1.Decision(plan_digest: \"{}\", verdict: Approve, entries: [(\"orders/send\", Cancel)])",
        "56".repeat(32)
    );
    let document = config::decode(file.as_bytes()).ok().unwrap();
    let frame = |doc| {
        decision::frame(&operation, &plan, &hash, doc)
            .ok()
            .unwrap()
            .encode()
    };
    let expected = Ask::Decide(
        operation.clone(),
        hash.to_vec(),
        Verdict::Approve(Fates {
            all: None,
            entries: vec![(b"orders/send".to_vec(), HeldFate::Cancel)],
        }),
    )
    .encode();
    assert_eq!(frame(entered), expected);
    assert_eq!(frame(document), expected);
    for entries in [
        "[]",
        "[(\"other\", Cancel)]",
        "[(\"orders/send\", Cancel),(\"extra\", Release)]",
        "[(\"orders/send\", Cancel),(\"orders/send\", Release)]",
    ] {
        let data = file.replace("[(\"orders/send\", Cancel)]", entries);
        assert!(
            config::decode(data.as_bytes())
                .and_then(|d| decision::frame(&operation, &plan, &hash, d))
                .is_err(),
            "{entries}"
        );
    }
}

#[test]
fn open_class_declaration_refuses_net_before_registration() {
    use super::config;
    use crate::operator::{Class, ClassTemplate, OpenKind};

    let temp = tempfile::tempdir().unwrap();
    let manifest = temp.path().join("hirsel.hcfg");
    let state = temp.path().join("state");
    let member = |name, role, recipe, grant, places| {
        format!(
            r#"("{name}", StackMember(role: {role}, {recipe} package: Package(
    name: "local/{name}", version: "1.0.0", min_hirsel: "0.4.4", charge: ChargeV1,
    sources: [("main.hirsel", "main")], dependencies: [],
    program: Some(Program(grants: Some([{grant}]))), deploy: Some(Deploy(places: [{places}])),
)))"#
        )
    };
    let hub = member(
        "hub",
        "Root",
        format!(r#"recipe: Some("{}"),"#, "a".repeat(64)),
        "Clock",
        r#"Open(param: "child", templates: 1, children: 1, retire: Delete)"#,
    );
    let write = |grant| {
        let child = member("child", "Template", String::new(), grant, "");
        std::fs::write(
            &manifest,
            format!("pkg_v1.Stack(members: [{hub}, {child}])"),
        )
        .unwrap();
    };

    write("Clock");
    let plan = config::group(&manifest, Some("hub"), &state, &[]).unwrap();
    let [class] = plan.registration.classes.as_slice() else {
        panic!("expected one open class");
    };
    let ClassTemplate::Open(line) = &class.template else {
        panic!("expected an open class");
    };
    assert_eq!(line.kinds, [OpenKind::Clock]);

    write(r#"Net(Connect(cidr: "127.0.0.0/8", first_port: 443, last_port: 443))"#);
    let Err(refusal) = config::group(&manifest, Some("hub"), &state, &[]) else {
        panic!("an Open class with a Net grant produced a registration");
    };
    assert!(matches!(refusal.restore_refusal(), Class::Invalid));
    let detail = refusal.to_string();
    assert!(
        detail.contains("open class template child requests unsupported grant Net"),
        "{detail}"
    );
    assert!(!state.exists());
}

#[test]
fn pitr_single_region_direct_hcfg_and_offline_plan_agree() {
    use super::{config, finite::Envelope, submit};
    use hirsel_cli_args::{Action, Invocation, parse};
    use std::fs;

    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let stack_dir = root.join("stack");
    fs::create_dir_all(&stack_dir).unwrap();
    let recipe = "a".repeat(64);
    let manifest = format!(
        r#"pkg_v1.Stack(
    members: [("web", StackMember(
        role: Root,
        recipe: Some("{recipe}"),
        package: Package(
            name: "local/web",
            version: "1.0.0",
            min_hirsel: "0.4.4",
            charge: ChargeV1,
            sources: [("main.hirsel", "main")],
            dependencies: [],
            program: Some(Program(grants: Some([Clock]))),
            deploy: Some(Deploy(
                serve: Some([Http(["app.example.org"])]),
                memory_bytes: Some(268435456),
                places: [],
                keep: Some(Keep(pitr_days: Some(30), recordings_days: None)),
                spread: Some(Regions(["fr-par"])),
            )),
        ),
    ))],
)"#
    );
    let dir_manifest = stack_dir.join("hirsel.hcfg");
    let direct_manifest = root.join("stack.hcfg");
    fs::write(&dir_manifest, &manifest).unwrap();
    fs::write(&direct_manifest, &manifest).unwrap();

    // 1. Both hirsel_config_schema (data check) and Declaration::read + group accept pitr_days + single-region spread.
    let decl = config::Declaration::read(&direct_manifest, &[]).unwrap();
    assert!(decl.is_stack());
    let plan = decl
        .group("web", std::path::Path::new("/srv/host"))
        .unwrap();
    assert_eq!(plan.registration.pitr_days, Some(30));
    assert_eq!(plan.spread.as_deref(), Some(&["fr-par".to_owned()][..]));
    assert!(plan.registration.record.is_none());

    let region_manifest = root.join("region.hcfg");
    let boundary = "é".repeat(64);
    fs::write(&region_manifest, manifest.replace("fr-par", &boundary)).unwrap();
    assert!(config::Declaration::read(&region_manifest, &[]).is_ok());
    for invalid in [
        boundary + "a",
        "eu\u{2028}west".into(),
        "eu\u{2029}west".into(),
    ] {
        fs::write(&region_manifest, manifest.replace("fr-par", &invalid)).unwrap();
        let error = config::Declaration::read(&region_manifest, &[])
            .err()
            .expect("invalid region reached deployment planning");
        assert!(error.to_string().contains("spread region"), "{error}");
    }

    // The host's archive laws hand-write a reviewed row's `spread` (ONE_REGION and
    // TWO_REGIONS in core/programs/platform/platform-stack-archive-laws.hirsel). Bug: the
    // lowering's projection drifts and those laws keep reading a shape the CLI never sends.
    // Law: the lowering of one and two regions is exactly those constants.
    hirsel_core_eval::validate::install();
    for (regions, expected) in [
        (
            r#"["nl-ams"]"#,
            r#"{"case":"Some","fields":[{"case":"Regions","fields":[["nl-ams"]]}]}"#,
        ),
        (
            r#"["nl-ams", "fr-par"]"#,
            r#"{"case":"Some","fields":[{"case":"Regions","fields":[["nl-ams","fr-par"]]}]}"#,
        ),
    ] {
        let lowered = hirsel_config_schema::deployment::lower(
            manifest.replace(r#"["fr-par"]"#, regions).as_bytes(),
            &Default::default(),
        )
        .unwrap();
        assert_eq!(
            lowered.rows["web"]["package"]["deploy"]["fields"][0]["spread"],
            serde_json::from_str::<serde_json::Value>(expected).unwrap(),
            "{regions}"
        );
    }

    // 2. Multi-region spread on a single host is still explicitly refused.
    let multi_manifest = root.join("multi.hcfg");
    fs::write(
        &multi_manifest,
        manifest.replace(r#"["fr-par"]"#, r#"["fr-par", "nl-ams"]"#),
    )
    .unwrap();
    let multi_decl = config::Declaration::read(&multi_manifest, &[]).unwrap();
    let err = multi_decl
        .group("web", std::path::Path::new("/srv/host"))
        .err()
        .expect("multi-region spread must be refused on single host");
    assert!(err.to_string().contains("multi-region"), "{err}");

    // 3. Offline --plan works with ZERO contexts for both directory and direct *.hcfg file.
    let run_submit = |args: &[&str]| -> (Result<(), super::finite::Failure>, Envelope) {
        let Action::Invoke(Invocation::Deploy(req)) =
            parse(args.iter().map(|s| (*s).to_owned())).unwrap()
        else {
            panic!("expected deploy invocation for {args:?}");
        };
        let mut env = Envelope::read("deploy");
        env.contract = super::finite::ContractMode::Submit;
        let res = submit::submit_for_test(req, &mut env);
        (res, env)
    };

    for target in [
        stack_dir.to_str().unwrap(),
        direct_manifest.to_str().unwrap(),
    ] {
        let (res, env) = run_submit(&["deploy", target, "--plan", "--offline", "--json"]);
        assert!(res.is_ok(), "{target}: {res:?}");
        assert_eq!(env.contract, super::finite::ContractMode::Plan);
        assert_eq!(env.exit, 0);
        assert_eq!(env.outcome.kind, "Planned");
        assert_eq!(env.outcome.effect, super::finite::Effect::None);
        let result = env.result_ref();
        assert_eq!(result["mode"], "offline");
        assert_eq!(result["stack"], "web");
        let roots = result["roots"].as_array().unwrap();
        assert_eq!(roots.len(), 1);
        assert_eq!(roots[0]["group"], "web");
        assert_eq!(roots[0]["recipe"], recipe);
        assert_eq!(roots[0]["recipe_resolved"], false);
        assert_eq!(roots[0]["create"]["pitr_days"], 30);
        assert_eq!(roots[0]["create"]["spread"], serde_json::json!(["fr-par"]));
        // Bug: the plan claimed `Planned` for a root the host refuses with `BucketRequired`
        // or `LifecycleUnknown`. Law: offline, the plan names the bucket and lifecycle
        // condition on the root, in top-level diagnostics (note) and in the text.
        assert!(
            env.diagnostics
                .iter()
                .any(|d| d.severity == super::finite::DiagnosticSeverity::Note
                    && d.message.contains("FleetArchiveLifecycle")),
            "{:?}",
            env.diagnostics
        );
        assert_eq!(
            roots[0]["conditions"][0]["condition"],
            "FleetArchiveLifecycle"
        );
        assert!(
            env.text.iter().any(|line| line.starts_with("web: ")
                && line.contains("Fleet bucket")
                && line.contains("lifecycle")),
            "{:?}",
            env.text
        );
    }

    // 9408: a PITR root's archive covers its own Store only, so the offline plan reports the
    // host's InvalidRetention refusal for a root with Place classes or recordings, and for a
    // spread over two regions, instead of `Planned`. The text names the root and the check.
    let child = r#"("child", StackMember(role: Template, package: Package(
            name: "local/child", version: "1.0.0", min_hirsel: "0.4.4", charge: ChargeV1,
            sources: [("main.hirsel", "main")], dependencies: [],
            program: Some(Program(grants: Some([Clock]))), deploy: Some(Deploy(places: [])),
        )))"#;
    let with_class = manifest
        .replace(
            "places: [],",
            r#"places: [Open(param: "child", templates: 1, children: 1, retire: Delete)],"#,
        )
        .replace("    ))],\n)", &format!("    )), {child}],\n)"));
    assert_ne!(with_class, manifest);
    for (label, text, check) in [
        (
            "class",
            with_class.clone(),
            "cannot declare Place classes (`child`)",
        ),
        (
            "recordings",
            manifest.replace("recordings_days: None", "recordings_days: Some(7)"),
            "cannot keep recordings (`recordings_days`)",
        ),
        (
            "two regions",
            manifest.replace(r#"["fr-par"]"#, r#"["fr-par", "nl-ams"]"#),
            "declares spread over 2 regions",
        ),
        (
            "class and two regions",
            with_class.replace(r#"["fr-par"]"#, r#"["fr-par", "nl-ams"]"#),
            "cannot declare Place classes (`child`)",
        ),
    ] {
        let refused = root.join(format!("{}.hcfg", label.replace(' ', "-")));
        fs::write(&refused, text).unwrap();
        let (res, _) = run_submit(&[
            "deploy",
            refused.to_str().unwrap(),
            "--plan",
            "--offline",
            "--json",
        ]);
        let failure = res.expect_err(label);
        assert_eq!(failure.field(), Some("manifest"), "{label}");
        let detail = failure.to_string();
        assert!(detail.contains(check), "{label}: {detail}");
        assert!(detail.starts_with("root `web`: "), "{label}: {detail}");
    }

    // 4. --offline refuses invalid flag combinations and missing recipes in --code-store.
    let (res, _) = run_submit(&["deploy", direct_manifest.to_str().unwrap(), "--offline"]);
    assert_eq!(res.unwrap_err().field(), Some("offline"));
    let (res, _) = run_submit(&[
        "deploy",
        direct_manifest.to_str().unwrap(),
        "--plan",
        "--offline",
        "--wait=5s",
    ]);
    assert_eq!(res.unwrap_err().field(), Some("wait"));
    let (res, _) = run_submit(&[
        "deploy",
        direct_manifest.to_str().unwrap(),
        "--plan",
        "--offline",
        "--context",
        "prod",
    ]);
    assert_eq!(res.unwrap_err().field(), Some("context"));

    let empty_store = root.join("empty-code-store");
    fs::create_dir_all(&empty_store).unwrap();
    let (res, _) = run_submit(&[
        "deploy",
        direct_manifest.to_str().unwrap(),
        "--plan",
        "--offline",
        "--code-store",
        empty_store.to_str().unwrap(),
    ]);
    assert!(
        res.is_err(),
        "missing recipe in --code-store must fail offline plan"
    );

    let missing_file = root.join("missing.hcfg");
    let (res, _) = run_submit(&[
        "deploy",
        missing_file.to_str().unwrap(),
        "--plan",
        "--offline",
    ]);
    let err = res.unwrap_err();
    assert_eq!(err.field(), Some("manifest"));
    assert!(err.to_string().contains("missing.hcfg"), "{err}");
}

#[test]
fn op_get_await_decision_flattens_plan_drops_uncomputed_and_keeps_u32_numeric() {
    use super::{conversation, saved_plan};
    use crate::{
        launcher::session::{Grants, Group, Wire},
        operator::*,
    };
    use serde_json::Value;
    use sha2::{Digest, Sha256};
    use std::{
        fs,
        io::{Read, Write},
        os::unix::{
            fs::PermissionsExt,
            net::{UnixListener, UnixStream},
        },
        path::Path,
        process::Command,
    };

    const AUTHORITY: u128 = 0x112233445566778899aabbccddeeff00;
    const REQ: [u8; 16] = [0x3c; 16];
    let (hi, lo) = ((AUTHORITY >> 64) as u64, AUTHORITY as u64);

    let uncomputed_plan = DeployPlan {
        recovery: None,
        domain: "hirsel.host.deploy.plan.v2".into(),
        authority: CatalogStore { hi, lo },
        request: REQ.to_vec(),
        intent_digest: vec![0x11; 32],
        desired_digest: Some(vec![0x22; 32]),
        input_digest: vec![0x33; 32],
        create: Some(Registration {
            name: "hub".into(),
            tenant: "t".into(),
            desired: b"row".to_vec(),
            trusted: true,
            listen: "127.0.0.1:8080".into(),
            memory: Some(268_435_456),
            args: vec![],
            record: None,
            fronts: vec![],
            packages: vec![],
            classes: vec![ClassLine {
                param: "tenants".into(),
                template: ClassTemplate::Fixed(crate::operator::FixedLine {
                    recipe: [0xab; 32],
                    bindings: vec![hirsel_core_driver::native::recipe_grants::EntryBinding {
                        kind: hirsel_core_ids::launch::GrantKind::Clock,
                        slot: 0,
                        param: "clock".into(),
                        values: vec!["Clock".into()],
                        policy: None,
                    }],
                }),
                children: 16,
                memory: Some(67_108_864),
                retire: Disposal::Keep,
            }],
            assets: None,
            pitr_days: None,
        }),
        entries: None,
        incarnation: Some(9),
        subject: Precondition {
            name: "hub".into(),
            generation: 9,
            predecessor: None,
            assembly: vec![],
            store_id: None,
            policy_digest: vec![],
        },
        facts: Decision {
            gate_toolchain: None,
            tree: None,
            root: Some(vec![0x44; 32]),
            stage: DecisionStage::Creation,
            grants: Grants::default(),
            approvals: None,
            migration: None,
            triggers: TriggerReport::default(),
            sizing: None,
            classes: vec![ClassCount {
                param: "tenants".into(),
                children: 16,
            }],
        },
    };
    let uncomputed_hash = Sha256::digest(uncomputed_plan.encode()).to_vec();

    // Check computed triggers keep u64 counters as decimal strings and u32 classes numeric.
    let mut computed_plan = uncomputed_plan.clone();
    computed_plan.entries = Some(vec![]);
    computed_plan.facts.triggers.rows.push(TriggerLine {
        class: 1,
        kind: 1,
        path: b"orders/send".to_vec(),
        schema: vec![5; 32],
        hold: Some(HeldBy::Cut),
        fate: None,
        count: u64::MAX,
        earliest_due: 42,
    });
    let computed_hash = Sha256::digest(computed_plan.encode()).to_vec();
    let computed_json = conversation::plan_json(&computed_plan, &computed_hash);
    assert_eq!(
        computed_json["facts"]["triggers"]["rows"][0]["count"],
        u64::MAX.to_string()
    );
    assert_eq!(
        computed_json["facts"]["triggers"]["rows"][0]["earliest_due"],
        "42"
    );
    assert_eq!(computed_json["facts"]["classes"][0]["children"], 16);
    assert_eq!(computed_json["create"]["places"][0]["children"], 16);

    let exe = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(std::env::var_os("HIRSEL_DEV_TEST_DRIVER").expect("bare driver"))
        .canonicalize()
        .unwrap();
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
    let sock_path = state.join("operator.sock");
    let listener = UnixListener::bind(&sock_path).unwrap();
    listener.set_nonblocking(true).unwrap();
    fs::set_permissions(&sock_path, fs::Permissions::from_mode(0o600)).unwrap();

    let read_ask = |socket: &mut UnixStream| -> Ask {
        let mut size = [0; 4];
        socket.read_exact(&mut size).unwrap();
        let mut body = vec![0; u32::from_le_bytes(size) as usize];
        socket.read_exact(&mut body).unwrap();
        Ask::decode(&body).unwrap()
    };
    let send_answer = |socket: &mut UnixStream, reply: Answer| {
        let bytes = reply.encode();
        socket
            .write_all(&(bytes.len() as u32).to_le_bytes())
            .unwrap();
        socket.write_all(&bytes).unwrap();
    };

    let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let done_host = done.clone();
    let plan_for_host = uncomputed_plan.clone();
    let hash_for_host = uncomputed_hash.clone();
    let host = std::thread::spawn(move || {
        let mut served = 0usize;
        while served < 2 {
            match listener.accept() {
                Ok((mut socket, _)) => {
                    socket.set_nonblocking(false).unwrap();
                    socket
                        .set_read_timeout(Some(std::time::Duration::from_secs(5)))
                        .unwrap();
                    assert_eq!(read_ask(&mut socket), Ask::Identify);
                    send_answer(&mut socket, Answer::Catalog(hi, lo));
                    let Ask::Pinned(got_hi, got_lo, inner) = read_ask(&mut socket) else {
                        panic!("expected pinned request");
                    };
                    assert_eq!((got_hi, got_lo), (hi, lo));
                    match Ask::decode(&inner).unwrap() {
                        Ask::Status(d) => {
                            assert_eq!(d, REQ);
                            send_answer(
                                &mut socket,
                                Answer::State(
                                    REQ.to_vec(),
                                    Principal::Uid(1001),
                                    Group {
                                        name: "hub".into(),
                                        incarnation: 9,
                                    },
                                    Input::Publication(vec![0x44; 32]),
                                    Phase::AwaitDecision(Box::new(plan_for_host.facts.clone())),
                                ),
                            );
                        }
                        Ask::Plan(d) => {
                            assert_eq!(d, REQ);
                            send_answer(
                                &mut socket,
                                Answer::Plan(plan_for_host.clone(), hash_for_host.clone()),
                            );
                        }
                        other => panic!("unexpected ask: {other:?}"),
                    }
                    served += 1;
                }
                Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                    if done_host.load(std::sync::atomic::Ordering::Acquire) {
                        break;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
                Err(err) => panic!("accept failed: {err}"),
            }
        }
        served
    });

    let config = root.join("config");
    fs::create_dir_all(config.join("hirsel")).unwrap();
    fs::set_permissions(&config, fs::Permissions::from_mode(0o700)).unwrap();
    fs::set_permissions(config.join("hirsel"), fs::Permissions::from_mode(0o700)).unwrap();
    let pin = config.join("hirsel/contexts.json");
    fs::write(
        &pin,
        serde_json::json!({
            "active": "test",
            "entries": {
                "test": {
                    "kind": "local",
                    "state": state,
                    "authority": format!("{AUTHORITY:032x}")
                }
            }
        })
        .to_string(),
    )
    .unwrap();
    fs::set_permissions(&pin, fs::Permissions::from_mode(0o600)).unwrap();

    let op_id = format!(
        "host/{AUTHORITY:032x}/{}",
        hirsel_core_ids::hex::encode(&REQ)
    );
    let out = Command::new(&exe)
        .current_dir(&root)
        .env("XDG_CONFIG_HOME", &config)
        .args(["op", "get", &op_id, "--json"])
        .output()
        .unwrap();
    done.store(true, std::sync::atomic::Ordering::Release);
    let served = host.join().unwrap();
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}: {}\n{}",
        out.status,
        String::from_utf8_lossy(&out.stderr),
        String::from_utf8_lossy(&out.stdout)
    );
    assert_eq!(served, 2);
    let doc: Value = serde_json::from_slice(&out.stdout).unwrap();
    let result = &doc["result"];
    assert_eq!(doc["outcome"]["phase"], "awaiting a decision");
    assert!(
        result.get("plan").is_none(),
        "result.plan must be flattened: {result}"
    );
    assert!(
        result.get("decision").is_none(),
        "duplicate result.decision must be absent: {result}"
    );
    assert_eq!(
        result["plan_digest"],
        hirsel_core_ids::hex::encode(&uncomputed_hash)
    );
    assert_eq!(result["principal"], serde_json::json!({"uid": 1001}));
    assert_eq!(result["entries"], Value::Null);
    assert_eq!(result["facts"]["migration"], Value::Null);
    assert_eq!(result["facts"]["triggers"], Value::Null);
    assert_eq!(result["facts"]["classes"][0]["children"], 16);
    assert_eq!(result["create"]["places"][0]["children"], 16);
    assert!(!result.to_string().contains("\"uncomputed\""), "{result}");

    // Verify op get result matches the exact shape SavedPlan checks for op decide @PLAN.json.
    let mut saved_reply = serde_json::json!({
        "v": 2,
        "command": "deploy",
        "contract": "plan",
        "exit": 0,
        "operation": {"id": op_id, "authority": format!("{AUTHORITY:032x}")},
        "outcome": {"kind": "Planned", "effect": "none", "phase": "awaiting a decision"},
        "result": conversation::plan_json(&uncomputed_plan, &uncomputed_hash),
    });
    saved_reply["result"]["principal"] = super::principal_json(&Principal::Uid(1001));
    let saved = saved_plan::SavedPlan::parse(&saved_reply).unwrap();
    saved.check(result).unwrap();
}

#[test]
fn attested_submission_filters_grants_and_new_group_requires_trusted_flag() {
    use crate::{launcher::session::Wire, operator::*};
    use hirsel_core_driver::code_admission::ObjectKind;
    use hirsel_core_driver::code_store::CodeStore;
    use hirsel_core_ids::{ContentHash, DefPath};
    use hirsel_core_ir::Identity;
    use hirsel_core_ir::release_recipe::{Backend, Export, Launch, Recipe, Serve};
    use std::{
        fs,
        io::{Read, Write},
        os::unix::{
            fs::PermissionsExt,
            net::{UnixListener, UnixStream},
        },
        path::Path,
        process::Command,
    };

    const AUTHORITY: u128 = 0x0102030405060708090a0b0c0d0e0f10;
    let (hi, lo) = ((AUTHORITY >> 64) as u64, AUTHORITY as u64);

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
    let bounds = super::bounds::to_wire(&limits, policy, &state).unwrap();

    let code_dir = root.join("code-store");
    let store = CodeStore::new(&code_dir);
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
        toolchain: vec![],
        prepared: vec![],
        launch: Launch {
            backend: Backend::Cranelift,
            target: bounds.target.clone(),
            root_limit: 1,
            n_place: 1,
            exit_status: false,
            sizing: None,
            grants: vec![],
        },
    };
    let recipe_bytes = recipe.encode();
    let recipe_hash = store.put(ObjectKind::Recipe, &recipe_bytes).unwrap();
    let recipe_hex = recipe_hash.hash.to_string();

    // 1. submission() for an attested recipe filters full package grants to Foreign/Exec approvals.
    let lines = [
        "Clock",
        "Tasks",
        "Dir=.",
        "Foreign=app@1/main/I",
        "Exec=tools.hcfg build",
    ]
    .map(str::to_owned)
    .to_vec();
    let (_input, upload, source, approvals) = super::submission(
        None,
        Some(&recipe_hex),
        Some(CodeStore::new(&code_dir)),
        &lines,
        &bounds,
        None,
    )
    .unwrap();
    assert!(upload.is_some());
    assert!(source.is_none());
    assert_eq!(approvals.foreign, ["app@1/main/I"]);
    assert_eq!(approvals.exec, ["tools.hcfg build"]);

    // 2. deploy --recipe creating a fresh group without --set deploy.trusted=true fails with
    // exit 4 (NeedsFlag) before sending Ask::Register.
    let pkg = root.join("pkg");
    fs::create_dir_all(&pkg).unwrap();
    fs::write(
        pkg.join("hirsel.hcfg"),
        r#"pkg_v1.Package(name: "local/app", version: "1.0.0", min_hirsel: "0.4.4", charge: ChargeV1, sources: [], dependencies: [], program: Some(Program(grants: Some([Clock, Tasks]))), deploy: Some(Deploy(places: [])))"#,
    )
    .unwrap();
    let sock_path = state.join("operator.sock");
    let listener = UnixListener::bind(&sock_path).unwrap();
    listener.set_nonblocking(true).unwrap();
    fs::set_permissions(&sock_path, fs::Permissions::from_mode(0o600)).unwrap();

    let read_ask = |socket: &mut UnixStream| -> Ask {
        let mut size = [0; 4];
        socket.read_exact(&mut size).unwrap();
        let mut body = vec![0; u32::from_le_bytes(size) as usize];
        socket.read_exact(&mut body).unwrap();
        Ask::decode(&body).unwrap()
    };
    let send_answer = |socket: &mut UnixStream, reply: Answer| {
        let bytes = reply.encode();
        socket
            .write_all(&(bytes.len() as u32).to_le_bytes())
            .unwrap();
        socket.write_all(&bytes).unwrap();
    };

    let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let done_host = done.clone();
    let bounds_for_host = bounds.clone();
    let host = std::thread::spawn(move || {
        let mut observed = false;
        loop {
            match listener.accept() {
                Ok((mut socket, _)) => {
                    socket.set_nonblocking(false).unwrap();
                    socket
                        .set_read_timeout(Some(std::time::Duration::from_secs(5)))
                        .unwrap();
                    assert_eq!(read_ask(&mut socket), Ask::Identify);
                    send_answer(&mut socket, Answer::Catalog(hi, lo));
                    let Ask::Pinned(got_hi, got_lo, inner) = read_ask(&mut socket) else {
                        panic!("expected pinned request");
                    };
                    assert_eq!((got_hi, got_lo), (hi, lo));
                    match Ask::decode(&inner).unwrap() {
                        Ask::Bounds => {
                            send_answer(&mut socket, Answer::Bounds(bounds_for_host.clone()));
                        }
                        Ask::ObserveGroup(name) => {
                            assert_eq!(name, "app");
                            observed = true;
                            send_answer(
                                &mut socket,
                                Answer::Precondition(Precondition {
                                    name,
                                    generation: 1,
                                    predecessor: None,
                                    assembly: vec![],
                                    store_id: None,
                                    policy_digest: vec![],
                                }),
                            );
                        }
                        other => panic!("unexpected ask before trusted check: {other:?}"),
                    }
                }
                Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                    if done_host.load(std::sync::atomic::Ordering::Acquire) {
                        break;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
                Err(err) => panic!("accept failed: {err}"),
            }
        }
        observed
    });

    let config = root.join("config");
    fs::create_dir_all(config.join("hirsel")).unwrap();
    fs::set_permissions(&config, fs::Permissions::from_mode(0o700)).unwrap();
    fs::set_permissions(config.join("hirsel"), fs::Permissions::from_mode(0o700)).unwrap();
    let pin = config.join("hirsel/contexts.json");
    let entry = serde_json::json!({
        "kind": "local",
        "state": state,
        "authority": format!("{AUTHORITY:032x}")
    });
    let doc = serde_json::json!({"active": "test", "entries": {"test": entry}});
    fs::write(&pin, doc.to_string()).unwrap();
    fs::set_permissions(&pin, fs::Permissions::from_mode(0o600)).unwrap();

    let driver = std::env::var_os("HIRSEL_DEV_TEST_DRIVER").expect("bare driver");
    let exe = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(driver)
        .canonicalize()
        .unwrap();
    let out = Command::new(&exe)
        .current_dir(&root)
        .env("XDG_CONFIG_HOME", &config)
        .env("XDG_STATE_HOME", root.join("op-state"))
        .args([
            "deploy",
            pkg.to_str().unwrap(),
            "--recipe",
            &recipe_hex,
            "--code-store",
            code_dir.to_str().unwrap(),
            "--json",
        ])
        .output()
        .unwrap();
    done.store(true, std::sync::atomic::Ordering::Release);
    assert!(
        host.join().unwrap(),
        "deploy should have observed group before refusing"
    );
    assert_eq!(
        out.status.code(),
        Some(4),
        "{}: {}\n{}",
        out.status,
        String::from_utf8_lossy(&out.stderr),
        String::from_utf8_lossy(&out.stdout)
    );
    let doc: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(doc["outcome"]["kind"], "NeedsFlag");
    assert_eq!(doc["error"]["code"], "trusted_author_required");
    let msg = doc["error"]["message"].as_str().unwrap();
    assert!(msg.contains("--set deploy.trusted=true"), "{doc}");
}
