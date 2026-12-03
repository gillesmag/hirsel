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
        domain: "hirsel.host.deploy.plan.v1".into(),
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
        recipe: "{recipe}",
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
    assert_eq!(plan.pitr_days, Some(30));
    assert_eq!(plan.spread.as_deref(), Some(&["fr-par".to_owned()][..]));
    assert!(plan.registration.record.is_none());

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
    let run_submit = |args: &[&str]| -> (Result<(), super::finite::Failure>, Envelope<'static>) {
        let Action::Invoke(Invocation::Deploy(req)) =
            parse(args.iter().map(|s| (*s).to_owned())).unwrap()
        else {
            panic!("expected deploy invocation for {args:?}");
        };
        let mut env = Envelope::read("deploy");
        env.contract = "submit";
        let res = submit::submit_for_test(req, &mut env);
        (res, env)
    };

    for target in [
        stack_dir.to_str().unwrap(),
        direct_manifest.to_str().unwrap(),
    ] {
        let (res, env) = run_submit(&["deploy", target, "--plan", "--offline", "--json"]);
        assert!(res.is_ok(), "{target}: {res:?}");
        assert_eq!(env.contract, "plan");
        assert_eq!(env.exit, 0);
        assert_eq!(env.outcome["kind"], "Planned");
        assert_eq!(env.outcome["effect"], "none");
        assert_eq!(env.result["mode"], "offline");
        assert_eq!(env.result["stack"], "web");
        let roots = env.result["roots"].as_array().unwrap();
        assert_eq!(roots.len(), 1);
        assert_eq!(roots[0]["group"], "web");
        assert_eq!(roots[0]["recipe"], recipe);
        assert_eq!(roots[0]["recipe_resolved"], false);
        assert_eq!(roots[0]["create"]["pitr_days"], 30);
        assert_eq!(roots[0]["create"]["spread"], serde_json::json!(["fr-par"]));
    }

    // 4. --offline refuses invalid flag combinations and missing recipes in --code-store.
    let (res, _) = run_submit(&["deploy", direct_manifest.to_str().unwrap(), "--offline"]);
    assert_eq!(res.unwrap_err().field, Some("offline"));
    let (res, _) = run_submit(&[
        "deploy",
        direct_manifest.to_str().unwrap(),
        "--plan",
        "--offline",
        "--wait=5s",
    ]);
    assert_eq!(res.unwrap_err().field, Some("wait"));
    let (res, _) = run_submit(&[
        "deploy",
        direct_manifest.to_str().unwrap(),
        "--plan",
        "--offline",
        "--context",
        "prod",
    ]);
    assert_eq!(res.unwrap_err().field, Some("context"));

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
    assert_eq!(err.field, Some("manifest"));
    assert!(err.to_string().contains("missing.hcfg"), "{err}");
}
