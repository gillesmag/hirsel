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
