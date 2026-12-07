use super::*;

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
