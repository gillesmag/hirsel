use super::*;
use serde_json::json;

#[test]
fn refusal_codes_are_closed_snake_case_and_round_trip() {
    let mut seen = std::collections::BTreeSet::new();
    for &code in RefusalCode::ALL {
        let wire = code.as_str();
        assert!(seen.insert(wire), "duplicate RefusalCode wire name {wire}");
        assert_eq!(
            serde_json::to_value(code).unwrap(),
            Value::String(wire.to_owned()),
            "RefusalCode::{code:?} serde spelling disagrees with as_str"
        );
        assert_eq!(RefusalCode::from_wire(wire), Some(code));
        assert!(
            wire.starts_with(|c: char| c.is_ascii_lowercase())
                && wire
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_'),
            "RefusalCode {wire} is not snake_case"
        );
    }
}

#[test]
fn clean_success_envelope_validates_and_round_trips() {
    let env = Envelope::ok("check", ContractMode::Read, Some(json!({"accepted": true})));
    let value = serde_json::to_value(&env).unwrap();
    schema::validate_envelope(&value).expect("clean success envelope must validate");
    let decoded: Envelope<Value> = serde_json::from_value(value).unwrap();
    assert_eq!(decoded, env);
    assert!(decoded.diagnostics.is_empty());
    assert!(decoded.error.is_none());
}

#[test]
fn success_with_warning_validates_but_error_severity_on_exit_zero_is_rejected() {
    let mut env = Envelope::ok(
        "publish",
        ContractMode::Submit,
        Some(json!({"published": true})),
    );
    env.diagnostics.push(Diagnostic::warning(
        DiagnosticKind::Input,
        RefusalCode::RegistryInvalid,
        "scope has no recovery key",
    ));
    let ok_val = serde_json::to_value(&env).unwrap();
    schema::validate_envelope(&ok_val).expect("warning on exit 0 must validate");

    env.diagnostics.push(Diagnostic::error(
        DiagnosticKind::Refusal,
        RefusalCode::CheckRefused,
        "cannot have error diagnostic on exit 0",
    ));
    let bad_val = serde_json::to_value(&env).unwrap();
    assert!(
        schema::validate_envelope(&bad_val).is_err(),
        "error-severity diagnostic on exit 0 must be rejected by schema"
    );
}

#[test]
fn refusal_envelope_validates_and_catches_schema_violations() {
    let mut env: Envelope<Value> = Envelope::read("check");
    let mut diag = Diagnostic::error(
        DiagnosticKind::Refusal,
        RefusalCode::CheckRefused,
        "value moved here",
    );
    diag.rule = Some("OWN-7".into());
    diag.explain = Some(ExplainRef {
        shape: None,
        command: "hirsel explain OWN-7".into(),
        spec_url: Some("https://hirsel.ai/spec/memory#OWN-7".into()),
        statement: Some("A moved value cannot be used again.".into()),
    });
    diag.primary = Some(SourceSite {
        module: "src/main.hirsel".into(),
        span: Span { start: 10, end: 15 },
        line: Some(2),
        column: Some(5),
        end_line: Some(2),
        end_column: Some(10),
        line_text: Some("    use(x)".into()),
    });
    env.fail(
        Refusal::new(
            RefusalCode::CheckRefused,
            ExitClass::Negative,
            "the package has diagnostics",
            RetryPolicy::None,
            None,
        ),
        vec![diag],
    );
    env.next.push(NextAction::Explain {
        rule: "OWN-7".into(),
        argv: vec!["hirsel".into(), "explain".into(), "OWN-7".into()],
    });

    let value = serde_json::to_value(&env).unwrap();
    schema::validate_envelope(&value).expect("valid refusal envelope must validate");
    let decoded: Envelope<Value> = serde_json::from_value(value.clone()).unwrap();
    assert_eq!(decoded, env);

    // Negative oracle tests: schema validator MUST reject each mutation.
    let mut v1 = value.clone();
    v1["v"] = json!(1);
    assert!(schema::validate_envelope(&v1).is_err(), "v1 must fail");

    let mut no_diags = value.clone();
    no_diags["diagnostics"] = json!([]);
    assert!(
        schema::validate_envelope(&no_diags).is_err(),
        "empty diagnostics on exit != 0 must fail"
    );

    let mut warn_only = value.clone();
    warn_only["diagnostics"][0]["severity"] = json!("warning");
    assert!(
        schema::validate_envelope(&warn_only).is_err(),
        "warning-only diagnostics on exit != 0 must fail"
    );

    let mut dup_error_diags = value.clone();
    dup_error_diags["error"]["diagnostics"] = json!([]);
    assert!(
        schema::validate_envelope(&dup_error_diags).is_err(),
        "G-99 forbids error.diagnostics duplication"
    );

    let mut pascal_code = value.clone();
    pascal_code["error"]["code"] = json!("CheckRefused");
    assert!(
        schema::validate_envelope(&pascal_code).is_err(),
        "PascalCase refusal code must fail"
    );

    let mut extra_field = value.clone();
    extra_field["bogus"] = json!(true);
    assert!(
        schema::validate_envelope(&extra_field).is_err(),
        "additionalProperties must be rejected"
    );
}

#[test]
fn stream_records_validate_refusal_and_end_payloads() {
    let refusal = StreamRefusal::from_parts(
        Refusal::new(
            RefusalCode::InstallRefused,
            ExitClass::Negative,
            "install refused",
            RetryPolicy::None,
            None,
        ),
        vec![Diagnostic::error(
            DiagnosticKind::Refusal,
            RefusalCode::InstallRefused,
            "generation 2 failed check",
        )],
    );
    let rec = StreamRecord::refusal(json!({"dev": "local"}), refusal);
    let val = serde_json::to_value(&rec).unwrap();
    schema::validate_stream_record(&val).expect("StreamRecord::refusal must validate");

    let mut bad_rec = val.clone();
    bad_rec["payload"]["diagnostics"] = json!([]);
    assert!(
        schema::validate_stream_record(&bad_rec).is_err(),
        "StreamRecord::refusal without error diagnostics must fail"
    );

    let end_env: Envelope<Value> = Envelope::ok("dev", ContractMode::Execute, Some(json!({})));
    let end_rec = StreamRecord::end(json!({"dev": "local"}), &end_env);
    let end_val = serde_json::to_value(&end_rec).unwrap();
    schema::validate_stream_record(&end_val).expect("StreamRecord::end must validate");
}

crate::payload! {
    #[derive(Serialize)]
    struct Probe {
        name: String,
        paths: Vec<std::path::PathBuf>,
        count: u64,
        body: Value,
        #[serde(skip_serializing_if = "Option::is_none")]
        note: Option<String>,
    }
}

crate::payload! {
    #[derive(Serialize)]
    struct NoteOnly {
        note: String,
    }
}

crate::payload! {
    #[derive(Serialize)]
    struct WrongKind {
        note: u64,
    }
}

#[test]
fn payload_table_is_the_declared_fields_and_kinds() {
    use payload::Payload;
    assert_eq!(
        payload::describe::<Probe>(),
        json!({"fields":["name","paths","count","body"], "optional_fields":["note"],
            "types":{"name":"string","paths":"array","count":"integer","body":"any","note":"string"}})
    );
    // The table names exactly the keys a fully populated payload serializes.
    let full = Probe {
        name: String::new(),
        paths: Vec::new(),
        count: 0,
        body: Value::Null,
        note: Some(String::new()),
    };
    let mut keys: Vec<String> = serde_json::to_value(&full)
        .unwrap()
        .as_object()
        .unwrap()
        .keys()
        .cloned()
        .collect();
    let mut names: Vec<String> = Probe::FIELDS.iter().map(|f| f.name.to_owned()).collect();
    names.sort();
    keys.sort();
    assert_eq!(keys, names);
    // Partial payloads stay inside the whole only with the same name and kind.
    assert!(payload::covers(Probe::FIELDS, NoteOnly::FIELDS));
    assert!(!payload::covers(NoteOnly::FIELDS, Probe::FIELDS));
    assert!(!payload::covers(Probe::FIELDS, WrongKind::FIELDS));
}
