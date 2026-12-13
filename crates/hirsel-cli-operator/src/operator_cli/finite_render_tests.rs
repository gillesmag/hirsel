use super::*;
use crate::operator_cli::repair;
use hirsel_cli_output::located_edit;

#[test]
fn package_edit_summary_keeps_the_decision_and_signature_delta() {
    for command in ["add", "update", "op decide"] {
        let mut reply = Envelope::read(command);
        reply.contract = ContractMode::Plan;
        reply.fail(Failure::decision_required(
            "reachable package authority expands",
        ));
        reply.outcome.kind = "AwaitDecision".into();
        reply.set_target(json!({"kind":"workspace", "path":"/work/demo"}));
        reply.set_result(json!({
            "action": "update",
            "plan_digest": "sha256:example",
            "plan": {
                "exports": {"example.test/lib@1": {"api/f": {
                    "before": "fn f() -> u32", "after": "fn f() -> u64"
                }}},
                "authority": {"example.test/lib@1": {"before":"pure", "after":["Net"]}}
            },
            "evidence": {"registry": "opaque machine evidence"}
        }));
        reply.next.push(next_op_decide("@RECEIPT.json", None));

        let human = reply.human();
        assert_eq!(reply.exit, 75);
        for expected in [
            "AwaitDecision",
            "- api/f  fn f() -> u32",
            "+ api/f  fn f() -> u64",
            "example.test/lib@1 authority pure -> Net",
            "plan_digest sha256:example",
            "--plan --json",
            "next hirsel op decide @RECEIPT.json",
        ] {
            assert!(human.contains(expected), "{human}");
        }
        assert!(!human.contains("opaque machine evidence"), "{human}");
        assert!(!human.contains('{'), "{human}");

        let machine = serde_json::to_value(&reply).unwrap();
        hirsel_envelope::schema::validate_envelope(&machine).unwrap();
        assert_eq!(machine["v"], 2);
        assert_eq!(machine["command"], command);
        assert_eq!(machine["exit"], 75);
        assert_eq!(machine["result"], *reply.result_ref());
        assert_eq!(machine["next"], json!(reply.next));
        assert_eq!(machine["error"]["code"], "decision_input_required");
        assert_eq!(machine["diagnostics"][0]["severity"], "error");
    }
}

#[test]
fn operator_reads_show_row_ids_and_follow_up_commands() {
    let mut reply = Envelope::read("ps");
    reply.set_result(json!({
        "groups": [{"group":"notes", "health":"ready", "operation":{"id":"host/1/2"}}],
        "after": "notes"
    }));
    reply.next.push(next_op_get("host/1/2"));
    let human = reply.human();
    assert!(
        human.contains("group notes, health ready, operation host/1/2"),
        "{human}"
    );
    assert!(human.contains("after notes"), "{human}");
    assert!(human.contains("next hirsel op get host/1/2"), "{human}");
    assert!(!human.contains('{'), "{human}");
}

#[test]
fn operator_add_names_consent_and_the_next_command() {
    let mut reply = Envelope::read("add");
    reply.fail(Failure::needs_flag(
        RefusalCode::NeedsFlag,
        "rerun with --allow",
    ));
    reply.next.push(next_command("hirsel add worker --allow"));
    let human = reply.human();
    assert!(human.contains("add NeedsFlag (effect none, exit 4)"));
    assert!(human.contains("consent rerun with --allow"));
    assert!(human.contains("next hirsel add worker --allow"));
    assert!(!human.contains('{'), "{human}");
}

#[test]
fn a_consent_refusal_names_its_rerun_as_the_same_command_line() {
    let cli::Action::Invoke(cli::Invocation::Deploy(request)) = cli::parse(
        [
            "deploy",
            "--recipe",
            "abc",
            "--set",
            "deploy.trusted=false",
            "--set",
            "deploy.target=x",
            "--context",
            "my host",
            "spec",
        ]
        .map(str::to_owned),
    )
    .unwrap() else {
        panic!("expected a deploy invocation");
    };
    let mut reply = Envelope::read("deploy");
    reply.rerun = Some(request.rerun());
    reply.fail(repair::untrusted_author());
    let argv = [
        "hirsel",
        "deploy",
        "spec",
        "--recipe",
        "abc",
        "--set",
        "deploy.target=x",
        "--context",
        "my host",
        "--set",
        "deploy.trusted=true",
    ];
    assert_eq!(
        reply.next,
        vec![NextAction::Argv {
            argv: argv.map(str::to_owned).to_vec(),
            method: None,
            summary: Some("rerun with consent".into()),
        }]
    );
    let human = reply.human();
    assert!(
        human.contains(
            "next hirsel deploy spec --recipe abc --set deploy.target=x --context 'my host' --set deploy.trusted=true"
        ),
        "{human}"
    );
}

#[test]
fn a_missing_grant_names_the_manifest_edit_then_the_rerun() {
    let manifest = b"pkg_v1.Package(program: Some(Program(grants: Some([Clock]))))\n";
    let edit = hirsel_core_driver::grant_insertion(manifest, "program.grants", "Foreign(\"a/b\")")
        .expect("a written program.grants");
    let edit = located_edit(
        manifest,
        hirsel_envelope::Edit {
            module: "hirsel.hcfg".into(),
            ..edit
        },
    );
    assert_eq!(
        (
            edit.line,
            edit.column,
            edit.old.as_str(),
            edit.text.as_str()
        ),
        (Some(1), Some(57), "", ", Foreign(\"a/b\")")
    );
    let mut reply = Envelope::read("deploy");
    let cli::Action::Invoke(cli::Invocation::Deploy(request)) =
        cli::parse(["deploy", "spec"].map(str::to_owned)).unwrap()
    else {
        panic!("expected a deploy invocation");
    };
    reply.rerun = Some(request.rerun());
    let action = NextAction::Edit {
        fix: hirsel_envelope::Fix {
            verified: None,
            applicability: hirsel_envelope::Applicability::Maybe,
            edits: vec![edit],
            signature: None,
        },
        summary: None,
    };
    reply.fail(repair::missing_grant(
        "the recipe grants Foreign=a/b".into(),
        "Foreign=a/b",
        Some(action.clone()),
    ));
    assert_eq!(reply.next[0], action);
    assert!(
        matches!(&reply.next[1], NextAction::Argv { argv, .. } if argv == &["hirsel", "deploy", "spec"])
    );
    let human = reply.human();
    assert!(
        human.contains("next edit hirsel.hcfg:1:57: insert , Foreign(\"a/b\")"),
        "{human}"
    );
}

#[test]
fn tape_verify_cli_emits_human_and_validated_json_envelopes() {
    let valid_bytes = crate::tape_cli::minimal_valid_tape_for_test();

    let dir = tempfile::tempdir().unwrap();
    let ok_path = dir.path().join("ok.tape");
    std::fs::write(&ok_path, &valid_bytes).unwrap();
    let mut damaged_bytes = valid_bytes;
    *damaged_bytes.last_mut().unwrap() ^= 0xff;
    let bad_path = dir.path().join("bad.tape");
    std::fs::write(&bad_path, &damaged_bytes).unwrap();
    let missing_path = dir.path().join("missing.tape");

    let run = |args: &[&str]| -> (i32, String, String) {
        let cli::Action::Invoke(cli::Invocation::Tape(req)) =
            cli::parse(args.iter().map(|s| (*s).to_owned())).unwrap()
        else {
            panic!("expected tape invocation for {args:?}");
        };
        let (res, cap) = hirsel_guard::output::capture(|| tape_export(req));
        (
            res.unwrap(),
            String::from_utf8(cap.out).unwrap(),
            String::from_utf8(cap.err).unwrap(),
        )
    };

    let (code, out, err) = run(&["tape", "verify", ok_path.to_str().unwrap()]);
    assert_eq!(code, 0, "{out}\n{err}");
    assert_eq!(
        out.trim(),
        "verify: consistent (sealed: 1, opaque: 0, pruned: 0, blobs: 0)"
    );
    assert!(err.is_empty(), "{err}");

    let (code, out, err) = run(&["tape", "verify", ok_path.to_str().unwrap(), "--json"]);
    assert_eq!(code, 0, "{out}\n{err}");
    let env: serde_json::Value = serde_json::from_str(&out).unwrap();
    hirsel_envelope::schema::validate_envelope(&env).unwrap();
    assert_eq!(env["command"], "tape verify");
    assert_eq!(env["outcome"]["kind"], "Consistent");
    assert_eq!(env["result"]["consistent"], true);
    assert_eq!(env["result"]["sealed"], 1);
    assert_eq!(env["result"]["violations"], json!([]));

    let (code, out, err) = run(&["tape", "verify", bad_path.to_str().unwrap()]);
    assert_eq!(code, 1, "{out}\n{err}");
    assert!(out.is_empty(), "{out}");
    assert_eq!(err.trim(), "verify: DamagedBlock at block 1");

    let (code, out, err) = run(&["tape", "verify", bad_path.to_str().unwrap(), "--json"]);
    assert_eq!(code, 1, "{out}\n{err}");
    let env: serde_json::Value = serde_json::from_str(&out).unwrap();
    hirsel_envelope::schema::validate_envelope(&env).unwrap();
    assert_eq!(env["exit"], 1);
    assert_eq!(env["result"]["consistent"], false);
    assert_eq!(env["result"]["violations"][0]["kind"], "DamagedBlock");
    assert_eq!(env["result"]["violations"][0]["block"], 1);

    let (code, out, err) = run(&["tape", "verify", missing_path.to_str().unwrap()]);
    assert_eq!(code, 2, "{out}\n{err}");
    assert!(err.starts_with("verify: refused: "), "{err}");

    let (code, out, err) = run(&["tape", "verify", missing_path.to_str().unwrap(), "--json"]);
    assert_eq!(code, 2, "{out}\n{err}");
    let env: serde_json::Value = serde_json::from_str(&out).unwrap();
    hirsel_envelope::schema::validate_envelope(&env).unwrap();
    assert_eq!(env["exit"], 2);
}

#[test]
fn tape_prune_cli_emits_human_and_validated_json_envelopes() {
    let valid_bytes = crate::tape_cli::minimal_valid_tape_for_test();
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("ok.tape");
    std::fs::write(&src, &valid_bytes).unwrap();

    let run = |args: &[&str]| -> (i32, String, String) {
        let cli::Action::Invoke(cli::Invocation::Tape(req)) =
            cli::parse(args.iter().map(|s| (*s).to_owned())).unwrap()
        else {
            panic!("expected tape invocation for {args:?}");
        };
        let (res, cap) = hirsel_guard::output::capture(|| tape_export(req));
        (
            res.unwrap(),
            String::from_utf8(cap.out).unwrap(),
            String::from_utf8(cap.err).unwrap(),
        )
    };

    let out1 = dir.path().join("p1.tape");
    let (code, out, err) = run(&[
        "tape",
        "prune",
        src.to_str().unwrap(),
        "--out",
        out1.to_str().unwrap(),
        "--keep-last-epochs",
        "2",
    ]);
    assert_eq!(code, 0, "{out}\n{err}");
    assert!(
        out.trim()
            .contains("kept: 1, opaque: 0, pruned: 0, blobs: 0/0"),
        "{out}"
    );
    assert!(err.is_empty(), "{err}");

    let out2 = dir.path().join("p2.tape");
    let (code, out, err) = run(&[
        "tape",
        "prune",
        src.to_str().unwrap(),
        "--out",
        out2.to_str().unwrap(),
        "--keep-last-epochs",
        "2",
        "--json",
    ]);
    assert_eq!(code, 0, "{out}\n{err}");
    let env: serde_json::Value = serde_json::from_str(&out).unwrap();
    hirsel_envelope::schema::validate_envelope(&env).unwrap();
    assert_eq!(env["command"], "tape prune");
    assert_eq!(env["outcome"]["kind"], "Pruned");
    assert_eq!(env["result"]["kept_recorded"], 1);
    assert_eq!(env["result"]["pruned_total"], 0);

    let out3 = dir.path().join("p3.tape");
    let (code, _, err) = run(&[
        "tape",
        "prune",
        src.to_str().unwrap(),
        "--out",
        out3.to_str().unwrap(),
        "--drop-unit",
        "root",
    ]);
    assert_eq!(code, 2, "{err}");
    assert!(
        err.contains("prune: refused: cannot prune root stream 0"),
        "{err}"
    );
    assert!(!out3.exists());

    let (code, out, _) = run(&[
        "tape",
        "prune",
        src.to_str().unwrap(),
        "--out",
        out3.to_str().unwrap(),
        "--drop-unit",
        "root",
        "--json",
    ]);
    assert_eq!(code, 2, "{out}");
    let env: serde_json::Value = serde_json::from_str(&out).unwrap();
    hirsel_envelope::schema::validate_envelope(&env).unwrap();
    assert_eq!(env["exit"], 2);
}
