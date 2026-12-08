//! Regression laws for Slice 2 deploy ergonomics: per-member tenant/trusted,
//! member-scoped `--set deploy.<field>.<member>`, `--plan-out`, `op decide --approve`,
//! and `deploy --approve held|all|@FILE`.

#[test]
fn deploy_ergonomics_cli_grammar() {
    let accepts =
        |args: &[&str]| hirsel_cli_args::parse(args.iter().map(|word| word.to_string())).is_ok();
    for args in [
        vec![
            "deploy",
            "deploy/stack.hcfg",
            "--plan",
            "--offline",
            "--plan-out",
            "plan.json",
        ],
        vec!["deploy", "deploy/stack.hcfg", "--approve", "held"],
        vec!["deploy", "deploy/stack.hcfg", "--approve", "all"],
        vec!["deploy", "deploy/stack.hcfg", "--approve", "@plan.json"],
    ] {
        assert!(accepts(&args), "{args:?}");
    }
}

#[path = "dogfood_law.rs"]
mod dogfood;

#[test]
fn multi_root_stack_supports_member_tenant_trusted_and_scoped_settings() {
    use super::{config, finite::Envelope, submit};
    use hirsel_cli_args::{Action, Invocation, parse};
    use std::fs;

    let temp = crate::operator_cli::test_root::operator_test_root();
    let root = temp.path();
    let recipe_hub = "1".repeat(64);
    let recipe_int = "2".repeat(64);
    let manifest_path = root.join("cenote-stack.hcfg");
    let manifest = format!(
        r#"pkg_v1.Stack(
    members: [
        ("cenote-hub", StackMember(
            role: Root,
            recipe: Some("{recipe_hub}"),
            tenant: Some("cenote"),
            trusted: Some(true),
            package: Package(
                name: "local/cenote-hub",
                version: "1.0.0",
                min_hirsel: "0.4.4",
                charge: ChargeV1,
                sources: [("main.hirsel", "main")],
                dependencies: [],
                program: Some(Program(grants: Some([Clock]))),
                deploy: Some(Deploy(
                    serve: Some([Http(["hub.cenote.test"])]),
                    memory_bytes: Some(268435456),
                    places: [],
                    keep: Some(Keep(recordings_days: Some(7))),
                )),
            ),
        )),
        ("cenote-integrations", StackMember(
            role: Root,
            recipe: Some("{recipe_int}"),
            package: Package(
                name: "local/cenote-integrations",
                version: "1.0.0",
                min_hirsel: "0.4.4",
                charge: ChargeV1,
                sources: [("main.hirsel", "main")],
                dependencies: [],
                program: Some(Program(grants: Some([Clock]))),
                deploy: Some(Deploy(
                    serve: Some([Http(["int.cenote.test"])]),
                    memory_bytes: Some(134217728),
                    places: [],
                    tenant: Some("cenote"),
                    trusted: Some(false),
                )),
            ),
        )),
    ],
)"#
    );
    fs::write(&manifest_path, &manifest).unwrap();

    let settings = vec![
        "deploy.listen.cenote-hub=127.0.0.1:8400".into(),
        "deploy.listen.cenote-integrations=127.0.0.1:8401".into(),
        r#"deploy.arguments.cenote-hub=["--auth-listen","0.0.0.0:3044"]"#.into(),
        r#"deploy.arguments.cenote-integrations=["--worker"]"#.into(),
        "deploy.trusted=true".into(),
    ];
    let decl = config::Declaration::read(&manifest_path, &settings).unwrap();

    let hub = decl.group("cenote-hub").unwrap();
    assert_eq!(hub.registration.name, "cenote-hub");
    assert_eq!(hub.registration.tenant, "cenote");
    assert!(hub.registration.trusted);
    assert_eq!(hub.registration.listen, "127.0.0.1:8400");
    assert_eq!(
        hub.registration.record.as_ref().map(|r| r.retention_s),
        Some(7 * 86400)
    );
    assert!(
        hub.registration
            .args
            .ends_with(&["--auth-listen".into(), "0.0.0.0:3044".into()])
    );

    let integrations = decl.group("cenote-integrations").unwrap();
    assert_eq!(integrations.registration.name, "cenote-integrations");
    assert_eq!(integrations.registration.tenant, "cenote");
    // Explicit manifest `trusted: Some(false)` is preserved despite global `--set deploy.trusted=true`.
    assert!(!integrations.registration.trusted);
    assert_eq!(integrations.registration.listen, "127.0.0.1:8401");
    assert!(
        integrations
            .registration
            .args
            .ends_with(&["--worker".into()])
    );

    // Member-scoped `deploy.trusted.<member>` overrides manifest `trusted`.
    let override_settings = vec!["deploy.trusted.cenote-integrations=true".into()];
    let decl_override = config::Declaration::read(&manifest_path, &override_settings).unwrap();
    assert!(
        decl_override
            .group("cenote-integrations")
            .unwrap()
            .registration
            .trusted
    );

    // Unknown member in member-scoped setting and unknown global setting are both refused.
    assert!(
        config::Declaration::read(
            &manifest_path,
            &["deploy.listen.ghost=127.0.0.1:9999".into()],
        )
        .is_err()
    );
    let bad = config::Declaration::read(&manifest_path, &["deploy.bogus=1".into()]).unwrap();
    assert!(bad.group("cenote-hub").is_err());
    // A group's local Store is its group directory, where the launcher serves it from: no
    // setting moves it, globally or per member (launch.md "Group directories").
    for moved in [
        "deploy.store=/srv/cenote/store",
        "deploy.store.cenote-hub=/srv/cenote/hub-store",
    ] {
        let decl = config::Declaration::read(&manifest_path, &[moved.into()]).unwrap();
        let refused = decl.group("cenote-hub").err().map(|e| e.to_string());
        let key = moved.split_once('=').unwrap().0;
        assert_eq!(
            refused.as_deref(),
            Some(format!("unknown setting for this command: {key}").as_str()),
            "{moved}"
        );
    }

    // Offline --plan --plan-out writes the lowered plan JSON file cleanly.
    let plan_out = root.join("out/plan.json");
    let Action::Invoke(Invocation::Deploy(req)) = parse(
        [
            "deploy",
            manifest_path.to_str().unwrap(),
            "--plan",
            "--offline",
            "--plan-out",
            plan_out.to_str().unwrap(),
            "--set",
            "deploy.listen.cenote-hub=127.0.0.1:8400",
            "--set",
            "deploy.listen.cenote-integrations=127.0.0.1:8401",
            "--json",
        ]
        .map(str::to_owned),
    )
    .unwrap() else {
        panic!("expected deploy invocation");
    };
    let mut env = Envelope::read("deploy");
    env.contract = super::finite::ContractMode::Submit;
    submit::submit_for_test(req, &mut env).unwrap();
    let written: serde_json::Value = serde_json::from_slice(&fs::read(&plan_out).unwrap()).unwrap();
    assert_eq!(written["exit"], 0);
    assert_eq!(written["result"]["mode"], "offline");
    let roots = written["result"]["roots"].as_array().unwrap();
    assert_eq!(roots.len(), 2);
    assert_eq!(roots[0]["create"]["tenant"], "cenote");
    assert_eq!(roots[0]["create"]["listen"], "127.0.0.1:8400");
    assert_eq!(roots[1]["create"]["tenant"], "cenote");
    assert_eq!(roots[1]["create"]["listen"], "127.0.0.1:8401");
}

#[test]
fn saved_plan_approve_and_auto_approve_populate_held_paths() {
    use super::{
        context::Target,
        conversation::plan_json,
        decision::{self, DecisionSource, DeployApprove},
        finite::Envelope,
        receipt::Location,
        saved_plan::SavedPlan,
    };
    use crate::{
        launcher::session::{Grants, Group, Wire},
        operator::*,
    };
    use sha2::{Digest, Sha256};
    use std::{
        fs,
        io::{Read, Write},
        os::unix::{
            fs::PermissionsExt,
            net::{UnixListener, UnixStream},
        },
        thread,
    };

    let authority: u128 = 0x11112222333344445555666677778888;
    let hi = (authority >> 64) as u64;
    let lo = authority as u64;
    let operation = vec![0x77; 16];
    let make_plan = |stage: DecisionStage, held_paths: &[&[u8]]| -> (DeployPlan, Vec<u8>) {
        let plan = DeployPlan {
            recovery: None,
            domain: "hirsel.host.deploy.plan.v2".into(),
            authority: CatalogStore { hi, lo },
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
                stage,
                grants: Grants::default(),
                approvals: None,
                migration: None,
                triggers: TriggerReport {
                    unmatched: vec![],
                    rows: held_paths
                        .iter()
                        .map(|path| TriggerLine {
                            class: 1,
                            kind: 1,
                            path: path.to_vec(),
                            schema: vec![5; 32],
                            hold: Some(HeldBy::Cut),
                            fate: None,
                            count: 1,
                            earliest_due: 1,
                        })
                        .collect(),
                },
                classes: vec![],
                sizing: None,
            },
        };
        let hash = Sha256::digest(plan.encode()).to_vec();
        (plan, hash)
    };

    // 1. SavedPlan + DecisionSource::Approve populates held entries instead of empty `entries: []`.
    let (prepared_plan, prepared_hash) =
        make_plan(DecisionStage::Prepared, &[b"orders/sync", b"orders/send"]);
    let op_id = format!(
        "host/{authority:032x}/{}",
        hirsel_core_ids::hex::encode(&operation)
    );
    let reply = serde_json::json!({
        "v": 2,
        "command": "deploy",
        "contract": "plan",
        "exit": 0,
        "target": {"kind": "local"},
        "operation": {"id": op_id, "authority": format!("{authority:032x}")},
        "outcome": {"kind": "Planned", "effect": "none"},
        "result": plan_json(&prepared_plan, &prepared_hash),
        "error": null,
        "next": [],
    });
    let saved = SavedPlan::parse(&reply).unwrap();
    assert_eq!(saved.held_paths(), vec!["orders/send", "orders/sync"]);

    let temp = crate::operator_cli::test_root::operator_test_root();
    let approval_file = temp.path().join("approval.hcfg");
    let (doc, approval) = DecisionSource::Approve {
        path: Some(approval_file.to_string_lossy().into_owned()),
        digest: saved.digest.to_owned(),
        held: saved.held_paths(),
    }
    .read(|_, _| unreachable!())
    .unwrap();
    let ask = decision::frame(&operation, &prepared_plan, &prepared_hash, doc).unwrap();
    assert_eq!(
        ask,
        Ask::Decide(
            operation.clone(),
            prepared_hash.clone(),
            Verdict::Approve(Fates {
                all: None,
                entries: vec![
                    (b"orders/send".to_vec(), HeldFate::Release),
                    (b"orders/sync".to_vec(), HeldFate::Release),
                ],
            }),
        )
    );
    approval.unwrap().write().unwrap();
    let written_hcfg = fs::read_to_string(&approval_file).unwrap();
    assert!(written_hcfg.contains(r#"("orders/send", Release)"#));
    assert!(written_hcfg.contains(r#"("orders/sync", Release)"#));

    // 2. load_approval_file accepts both saved @PLAN.json and host_v1.Decision files.
    let saved_plan_file = temp.path().join("plan.json");
    fs::write(&saved_plan_file, serde_json::to_vec_pretty(&reply).unwrap()).unwrap();
    for path in [&saved_plan_file, &approval_file] {
        let loaded = decision::load_approval_file(path, &prepared_plan, &prepared_hash).unwrap();
        let loaded_ask =
            decision::frame(&operation, &prepared_plan, &prepared_hash, loaded).unwrap();
        assert_eq!(loaded_ask, ask);
    }

    // 3. auto_approve: --approve held releases Prepared holds, stops on Creation; --approve all approves Creation -> Prepared.
    let root = temp.path().canonicalize().unwrap();
    fs::set_permissions(&root, fs::Permissions::from_mode(0o700)).unwrap();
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

    let (creation_plan, creation_hash) = make_plan(DecisionStage::Creation, &[]);
    let (class_plan, class_hash) = make_plan(DecisionStage::Class, &[]);
    let creation_plan_server = creation_plan.clone();
    let creation_hash_server = creation_hash.clone();
    let prepared_plan_server = prepared_plan.clone();
    let prepared_hash_server = prepared_hash.clone();
    let op_server = operation.clone();
    let server = thread::spawn(move || {
        // Case A: --approve held on Creation -> fetches Plan, stops without sending Decide.
        let (mut s, req) = accept_pinned(&listener);
        assert_eq!(req, Ask::Plan(op_server.clone()));
        write_ans(
            &mut s,
            Answer::Plan(creation_plan_server.clone(), creation_hash_server.clone()),
        );
        drop(s);

        let (mut client, ask) = accept_pinned(&listener);
        assert_eq!(ask, Ask::Plan(op_server.clone()));
        write_ans(&mut client, Answer::Plan(class_plan, class_hash));
        drop(client);

        // Case B: --approve all across Creation -> Prepared -> Installed.
        let (mut s, req) = accept_pinned(&listener);
        assert_eq!(req, Ask::Plan(op_server.clone()));
        write_ans(
            &mut s,
            Answer::Plan(creation_plan_server.clone(), creation_hash_server.clone()),
        );
        drop(s);

        let (mut s, req) = accept_pinned(&listener);
        assert_eq!(
            req,
            Ask::Decide(
                op_server.clone(),
                creation_hash_server.clone(),
                Verdict::Approve(Fates::default()),
            )
        );
        let group = Group {
            name: "orders".into(),
            incarnation: 7,
        };
        write_ans(
            &mut s,
            Answer::State(
                op_server.clone(),
                Principal::Uid(operator_uid()),
                group.clone(),
                Input::Publication(vec![4; 32]),
                Phase::AwaitDecision(Box::new(prepared_plan_server.facts.clone())),
            ),
        );
        // Exchange::run queries Ask::Plan after receiving Phase::AwaitDecision.
        let (mut s2, req2) = accept_pinned(&listener);
        assert_eq!(req2, Ask::Plan(op_server.clone()));
        write_ans(
            &mut s2,
            Answer::Plan(prepared_plan_server.clone(), prepared_hash_server.clone()),
        );
        drop(s2);
        drop(s);

        // Next loop iteration fetches Plan for Prepared, then sends Decide with both held paths released.
        let (mut s, req) = accept_pinned(&listener);
        assert_eq!(req, Ask::Plan(op_server.clone()));
        write_ans(
            &mut s,
            Answer::Plan(prepared_plan_server.clone(), prepared_hash_server.clone()),
        );
        drop(s);

        let (mut s, req) = accept_pinned(&listener);
        assert_eq!(
            req,
            Ask::Decide(
                op_server.clone(),
                prepared_hash_server.clone(),
                Verdict::Approve(Fates {
                    all: None,
                    entries: vec![
                        (b"orders/send".to_vec(), HeldFate::Release),
                        (b"orders/sync".to_vec(), HeldFate::Release),
                    ],
                }),
            )
        );
        write_ans(
            &mut s,
            Answer::State(
                op_server,
                Principal::Uid(operator_uid()),
                group,
                Input::Publication(vec![4; 32]),
                Phase::Installed(
                    2,
                    vec![9; 32],
                    Report {
                        pause: Pause::NotStarted,
                        fetch_ns: None,
                        assemble_ns: None,
                        preview: Preview::default(),
                    },
                ),
            ),
        );
    });

    let target = Target::resolve(pin.to_str()).unwrap();
    let ops_root = root.join("ops");
    fs::create_dir_all(&ops_root).unwrap();
    fs::set_permissions(&ops_root, fs::Permissions::from_mode(0o700)).unwrap();
    let loc = Location {
        id: op_id.clone(),
        path: ops_root.join("host-test.json"),
    };

    // Case A: --approve held does NOT approve Creation stage.
    let mut env = Envelope::read("deploy");
    env.exit = 75;
    env.set_outcome("AwaitDecision", super::finite::Effect::None);
    decision::auto_approve(
        &target,
        authority,
        &operation,
        &loc,
        None,
        None,
        None,
        None,
        &DeployApprove::Held,
        &mut env,
    )
    .unwrap();
    assert_eq!(env.exit, 75);
    assert_eq!(env.outcome.kind, "AwaitDecision");

    decision::auto_approve(
        &target,
        authority,
        &operation,
        &loc,
        None,
        None,
        None,
        None,
        &DeployApprove::All,
        &mut env,
    )
    .unwrap();
    assert_eq!(env.exit, 75);
    assert_eq!(env.outcome.kind, "AwaitDecision");

    // Case B: --approve all approves Creation then Prepared (with held paths) and finishes Installed.
    decision::auto_approve(
        &target,
        authority,
        &operation,
        &loc,
        None,
        None,
        None,
        None,
        &DeployApprove::All,
        &mut env,
    )
    .unwrap();
    assert_eq!(env.exit, 0);
    assert_eq!(env.outcome.kind, "Completed");
    server.join().unwrap();
}

#[test]
fn recovery_evidence_escapes_group_name_leaf() {
    use super::conversation::plan_json;
    use crate::{launcher::session::Grants, operator::*};

    let plan = DeployPlan {
        recovery: Some(Recovery {
            parent: CatalogStore { hi: 1, lo: 2 },
            child: CatalogStore { hi: 3, lo: 4 },
            boundary: "cut".into(),
            branch: 0,
            cut: 5,
            at_ms: 1000,
            main_version: 5,
            main_at_ms: 1000,
            activation: 1,
            release_binding: "00".repeat(32),
            attempt: "11".repeat(16),
            assembly: None,
            bucket: None,
            code: None,
        }),
        domain: "hirsel.host.deploy.plan.v2".into(),
        authority: CatalogStore { hi: 1, lo: 1 },
        request: vec![0x77; 16],
        intent_digest: vec![3; 32],
        desired_digest: None,
        input_digest: vec![4; 32],
        create: None,
        entries: None,
        incarnation: Some(1),
        subject: Precondition {
            name: "Acme/Orders.1".into(),
            generation: 1,
            predecessor: None,
            assembly: vec![],
            store_id: None,
            policy_digest: vec![],
        },
        facts: Decision {
            gate_toolchain: None,
            tree: None,
            root: None,
            stage: DecisionStage::Creation,
            grants: Grants::default(),
            approvals: None,
            migration: None,
            triggers: TriggerReport {
                unmatched: vec![],
                rows: vec![],
            },
            classes: vec![],
            sizing: None,
        },
    };
    let json = plan_json(&plan, &[0xaa; 32]);
    assert_eq!(
        json["recovery"]["destination"],
        "groups/=41cme=2f=4frders=2e1/"
    );
}
