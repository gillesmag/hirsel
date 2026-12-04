//! Regression laws for B14: whole-stack `hirsel rollback --revision REV`.

#[test]
fn stack_rollback_cli_grammar_and_validation() {
    use super::{finite::Envelope, submit};
    use hirsel_cli_args::{Action, Invocation, parse};

    let rev = "a".repeat(64);
    for args in [
        vec!["rollback", "--revision", &rev],
        vec!["rollback", "--revision", &rev, "--wait", "--json"],
        vec![
            "rollback",
            "--revision",
            &rev,
            "--plan",
            "--plan-out",
            "rb.json",
        ],
        vec!["rollback", "--revision", &rev, "--approve", "all"],
        vec!["rollback", "2", "--group", "api", "--wait", "--json"],
    ] {
        assert!(
            parse(args.iter().map(|s| (*s).to_owned())).is_ok(),
            "{args:?}"
        );
    }
    // `--revision` is not accepted on `deploy`.
    assert!(
        parse(["deploy", "--revision", &rev].map(str::to_owned)).is_err(),
        "deploy must reject --revision"
    );

    // Invalid combinations rejected by `submit`:
    for bad in [
        vec!["rollback", "2", "--revision", &rev],
        vec!["rollback", "--revision", &rev, "--group", "api"],
        vec![
            "rollback",
            "--revision",
            &rev,
            "--set",
            "deploy.trusted=true",
        ],
        vec!["rollback", "--revision", "not-hex"],
    ] {
        let Action::Invoke(Invocation::Deploy(req)) =
            parse(bad.iter().map(|s| (*s).to_owned())).unwrap()
        else {
            panic!("expected Deploy invocation for {bad:?}");
        };
        let mut env = Envelope::read("rollback");
        assert!(
            submit::submit_for_test(req, &mut env).is_err(),
            "expected error for {bad:?}"
        );
    }
}

#[test]
fn stack_rollback_revision_end_to_end_without_manifest() {
    use super::{finite::Envelope, submit};
    use crate::{
        launcher::session::{Group, Wire},
        operator::*,
    };
    use hirsel_cli_args::{Action, Invocation, parse};
    use hirsel_core_ids::hex;
    use std::{
        fs,
        io::{Read, Write},
        os::unix::{
            fs::PermissionsExt,
            net::{UnixListener, UnixStream},
        },
        thread,
    };

    let authority: u128 = 0x3333444455556666777788889999aaaa;
    let hi = (authority >> 64) as u64;
    let lo = authority as u64;

    let parent = std::env::var_os("HIRSEL_OPERATOR_TEST_ROOT").unwrap_or_else(|| "/tmp".into());
    let temp = tempfile::tempdir_in(parent).unwrap();
    let root = temp.path().canonicalize().unwrap();
    fs::set_permissions(&root, fs::Permissions::from_mode(0o700)).unwrap();

    // Intentionally NO hirsel.hcfg anywhere in `root`: rollback --revision works without a manifest.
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

    let make_pre = |name: &str, generation: u64, pred: u64| Precondition {
        name: name.into(),
        generation,
        predecessor: Some(pred),
        assembly: vec![0x22; 32],
        store_id: None,
        policy_digest: vec![0x33; 32],
    };
    let make_reg = |name: &str, listen: &str| Registration {
        name: name.into(),
        tenant: "cenote".into(),
        listen: listen.into(),
        workdir: format!("/srv/{name}"),
        store: format!("/srv/{name}/live"),
        trusted: true,
        memory: None,
        args: vec![],
        packages: vec![],
        record: None,
        fronts: vec![],
        classes: vec![],
        assets: None,
        pitr_days: None,
        desired: vec![],
    };

    let target_rev = vec![0xab; 32];
    let current_head = vec![0xcd; 32];
    let new_rev = vec![0xef; 32];
    let api_recipe = vec![0x41; 32];
    let hub_recipe = vec![0x42; 32];

    let target_rev_s = target_rev.clone();
    let current_head_s = current_head.clone();
    let new_rev_s = new_rev.clone();
    let api_recipe_s = api_recipe.clone();
    let hub_recipe_s = hub_recipe.clone();

    let server = thread::spawn(move || {
        // --- Case 1: 2-root rollback + 1 genesis retire + 1 unchanged job ---
        let (mut s, req) = accept_pinned(&listener);
        assert_eq!(req, Ask::StackRollback(target_rev_s.clone()));
        write_ans(
            &mut s,
            Answer::StackRollback(StackRollbackPlan {
                stack: "cenote".into(),
                revision: target_rev_s.clone(),
                current_head: current_head_s.clone(),
                is_current: true,
                roots: vec![
                    StackRollbackRoot {
                        name: "cenote-extra".into(),
                        job: false,
                        action: StackRollbackAction::RollbackRetire(make_pre("cenote-extra", 9, 1)),
                    },
                    StackRollbackRoot {
                        name: "cenote-integrations".into(),
                        job: false,
                        action: StackRollbackAction::RollbackRelease(
                            make_pre("cenote-integrations", 5, 2),
                            Box::new(make_reg("cenote-integrations", "127.0.0.1:8401")),
                            1,
                            vec![0x11; 32],
                            api_recipe_s.clone(),
                        ),
                    },
                    StackRollbackRoot {
                        name: "migrate-job".into(),
                        job: true,
                        action: StackRollbackAction::RollbackUnchanged("release job".into()),
                    },
                    StackRollbackRoot {
                        name: "cenote-hub".into(),
                        job: false,
                        action: StackRollbackAction::RollbackRelease(
                            make_pre("cenote-hub", 4, 2),
                            Box::new(make_reg("cenote-hub", "127.0.0.1:8400")),
                            1,
                            vec![0x12; 32],
                            hub_recipe_s.clone(),
                        ),
                    },
                ],
            }),
        );
        drop(s);

        // Expect StackSave with previous = current_head and 2 release roots in reverse order.
        let (mut s, req) = accept_pinned(&listener);
        let Ask::StackSave(plan) = req else {
            panic!("expected StackSave, got {req:?}");
        };
        assert_eq!(plan.name, "cenote");
        assert_eq!(plan.previous.as_deref(), Some(current_head_s.as_slice()));
        assert_eq!(plan.roots.len(), 2);
        let receipts: Vec<StackReceipt> = plan
            .roots
            .iter()
            .map(|r| {
                let Ask::Begin(id, subject, input, ..) = Ask::decode(&r.begin).unwrap() else {
                    panic!("expected Begin root");
                };
                assert!(matches!(input, BeginInput::Publication(_)));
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
        write_ans(&mut s, Answer::StackSaved(new_rev_s.clone()));
        drop(s);

        let (mut s, req) = accept_pinned(&listener);
        assert_eq!(req, Ask::StackStatus(new_rev_s.clone()));
        write_ans(&mut s, Answer::StackStatus(new_rev_s, true, receipts));
        drop(s);

        // Release root 1: cenote-integrations -> Installed
        let (mut s, req) = accept_pinned(&listener);
        let Ask::Begin(id1, sub1, BeginInput::Publication(rec1), ..) = req else {
            panic!("expected Begin(Publication) for cenote-integrations, got {req:?}");
        };
        assert_eq!(sub1.name, "cenote-integrations");
        assert_eq!(rec1, api_recipe_s);
        write_ans(
            &mut s,
            Answer::State(
                id1,
                Principal::Uid(operator_uid()),
                Group {
                    name: "cenote-integrations".into(),
                    incarnation: 5,
                },
                Input::Publication(api_recipe_s),
                Phase::Installed(
                    3,
                    vec![0x11; 32],
                    Report {
                        archive: None,
                        pause: Pause::NotStarted,
                        fetch_ns: None,
                        assemble_ns: None,
                        preview: Preview::default(),
                    },
                ),
            ),
        );
        drop(s);

        // Release root 2: cenote-hub -> Installed
        let (mut s, req) = accept_pinned(&listener);
        let Ask::Begin(id2, sub2, BeginInput::Publication(rec2), ..) = req else {
            panic!("expected Begin(Publication) for cenote-hub, got {req:?}");
        };
        assert_eq!(sub2.name, "cenote-hub");
        assert_eq!(rec2, hub_recipe_s);
        write_ans(
            &mut s,
            Answer::State(
                id2,
                Principal::Uid(operator_uid()),
                Group {
                    name: "cenote-hub".into(),
                    incarnation: 4,
                },
                Input::Publication(hub_recipe_s),
                Phase::Installed(
                    3,
                    vec![0x12; 32],
                    Report {
                        archive: None,
                        pause: Pause::NotStarted,
                        fetch_ns: None,
                        assemble_ns: None,
                        preview: Preview::default(),
                    },
                ),
            ),
        );
        drop(s);

        // Retire root: cenote-extra -> Retired
        let (mut s, req) = accept_pinned(&listener);
        let Ask::Retire(id3, sub3, Disposal::Keep) = req else {
            panic!("expected Retire(Keep) for cenote-extra, got {req:?}");
        };
        assert_eq!(sub3.name, "cenote-extra");
        write_ans(
            &mut s,
            Answer::State(
                id3,
                Principal::Uid(operator_uid()),
                Group {
                    name: "cenote-extra".into(),
                    incarnation: 9,
                },
                Input::Publication(vec![0x22; 32]),
                Phase::Retired,
            ),
        );
        drop(s);

        // --- Case 2: All roots already at target -> AlreadyAt with 0 StackSave/Begin ---
        let (mut s, req) = accept_pinned(&listener);
        assert_eq!(req, Ask::StackRollback(target_rev_s.clone()));
        write_ans(
            &mut s,
            Answer::StackRollback(StackRollbackPlan {
                stack: "cenote".into(),
                revision: target_rev_s,
                current_head: current_head_s,
                is_current: false,
                roots: vec![StackRollbackRoot {
                    name: "cenote-hub".into(),
                    job: false,
                    action: StackRollbackAction::RollbackUnchanged(
                        "already at activation 1".into(),
                    ),
                }],
            }),
        );
        drop(s);
    });

    let rev_hex = hex::encode(&target_rev);
    let plan_out = root.join("rollback-out.json");
    let Action::Invoke(Invocation::Deploy(req)) = parse(
        [
            "rollback",
            "--revision",
            &rev_hex,
            "--context",
            pin.to_str().unwrap(),
            "--wait",
            "--plan-out",
            plan_out.to_str().unwrap(),
            "--json",
        ]
        .map(str::to_owned),
    )
    .unwrap() else {
        panic!("expected Deploy invocation");
    };
    let mut env = Envelope::read("rollback");
    submit::submit_for_test(req, &mut env).unwrap();
    assert_eq!(env.exit, 0);
    assert_eq!(env.outcome["kind"], "StackSaved");
    assert_eq!(env.result["stack"], "cenote");
    assert_eq!(env.result["rolled_back_revision"], rev_hex);
    assert_eq!(env.result["revision"], hex::encode(&new_rev));
    let roots = env.result["roots"].as_array().unwrap();
    assert_eq!(roots.len(), 4);
    assert_eq!(roots[0]["group"], "cenote-extra");
    assert_eq!(roots[0]["action"], "retire");
    assert_eq!(roots[1]["group"], "cenote-integrations");
    assert_eq!(roots[1]["action"], "rollback");
    assert_eq!(roots[1]["target_activation"], 1);
    assert_eq!(roots[2]["group"], "migrate-job");
    assert_eq!(roots[2]["action"], "unchanged");
    assert_eq!(roots[3]["group"], "cenote-hub");
    assert_eq!(roots[3]["action"], "rollback");
    assert!(plan_out.is_file(), "--plan-out file was not written");

    // Case 2: All unchanged -> AlreadyAt exit 0.
    let Action::Invoke(Invocation::Deploy(req2)) = parse(
        [
            "rollback",
            "--revision",
            &rev_hex,
            "--context",
            pin.to_str().unwrap(),
            "--wait",
            "--json",
        ]
        .map(str::to_owned),
    )
    .unwrap() else {
        panic!("expected Deploy invocation");
    };
    let mut env2 = Envelope::read("rollback");
    submit::submit_for_test(req2, &mut env2).unwrap();
    assert_eq!(env2.exit, 0);
    assert_eq!(env2.outcome["kind"], "AlreadyAt");
    assert_eq!(env2.result["already_at"], true);

    server.join().unwrap();
}
