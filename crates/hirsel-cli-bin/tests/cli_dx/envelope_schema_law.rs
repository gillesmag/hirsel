//! Canonical D5 / G-99 envelope schema law harness.
//!
//! Oracle: the Draft 2020-12 JSON Schema in `hirsel_envelope::schema::validate_envelope`
//! and `hirsel_cli_args::exits::admit`, never the CLI printer itself.
//! Created in Slice 1 and extended through Slice 6 to cover every JSON-capable command.

use super::{hirsel_bin, stderr, stdout};
use hirsel_envelope::{Envelope, SCHEMA_VERSION};
use serde_json::Value;
use std::path::Path;
use std::process::{Command, Output};

const FORBIDDEN_RESULT_KEYS: &[&str] = &[
    "diagnostics",
    "incomplete",
    "resources",
    "stopped",
    "warnings",
];

fn run_isolated(dir: &Path, args: &[&str]) -> Output {
    Command::new(hirsel_bin())
        .current_dir(dir)
        .env("XDG_RUNTIME_DIR", dir.join(".xdg-run"))
        .env("XDG_CACHE_HOME", dir.join(".xdg-cache"))
        .env("XDG_CONFIG_HOME", dir.join(".xdg-config"))
        .args(args)
        .output()
        .unwrap()
}

/// Assert every G-99 / D5 schema law against one finite `--json` CLI output.
pub(super) fn assert_envelope_law(
    output: &Output,
    expected_exit: i32,
    expected_command: &str,
) -> Value {
    let out = stdout(output);
    let err = stderr(output);
    assert_eq!(
        output.status.code(),
        Some(expected_exit),
        "command `{expected_command}` expected exit {expected_exit}, got {:?}\nstdout:\n{out}\nstderr:\n{err}",
        output.status.code()
    );
    let trimmed = out.trim();
    assert!(
        !trimmed.is_empty() && !trimmed.contains('\n'),
        "command `{expected_command}` must emit exactly one JSON line on stdout\nstdout:\n{out}\nstderr:\n{err}"
    );
    let doc: Value = serde_json::from_str(trimmed).unwrap_or_else(|e| {
        panic!("command `{expected_command}` emitted invalid JSON ({e}):\n{out}\nstderr:\n{err}")
    });

    // 1. Draft 2020-12 schema oracle.
    hirsel_envelope::schema::validate_envelope(&doc).unwrap_or_else(|e| {
        panic!(
            "command `{expected_command}` violated Draft 2020-12 envelope schema: {e:?}\ndoc:\n{}",
            serde_json::to_string_pretty(&doc).unwrap()
        )
    });

    // 2. Typed Rust Envelope<Value> round-trip.
    let typed: Envelope<Value> = serde_json::from_value(doc.clone()).unwrap_or_else(|e| {
        panic!("command `{expected_command}` failed Envelope<Value> round-trip: {e}\ndoc:\n{doc}")
    });
    assert_eq!(typed.v, SCHEMA_VERSION);
    assert_eq!(typed.command.as_ref(), expected_command);
    assert_eq!(typed.exit, expected_exit);

    // 3. Declared exit admission.
    hirsel_cli_args::exits::admit(expected_command, expected_exit);

    // 4. G-99 top-level diagnostics & non-duplication invariants.
    let diags = doc["diagnostics"]
        .as_array()
        .expect("top-level diagnostics must be an array");
    if let Some(result_obj) = doc["result"].as_object() {
        for forbidden in FORBIDDEN_RESULT_KEYS {
            assert!(
                !result_obj.contains_key(*forbidden),
                "command `{expected_command}` leaked forbidden key `result.{forbidden}`: {doc}"
            );
        }
    }
    if expected_exit == 0 {
        assert!(
            doc["error"].is_null(),
            "command `{expected_command}` exit 0 must have error: null: {doc}"
        );
        assert!(
            !diags.iter().any(|d| d["severity"] == "error"),
            "command `{expected_command}` exit 0 must not carry error-severity diagnostics: {doc}"
        );
    } else {
        let error = doc["error"].as_object().unwrap_or_else(|| {
            panic!("command `{expected_command}` non-zero exit must have error object: {doc}")
        });
        assert!(
            !error.contains_key("diagnostics"),
            "command `{expected_command}` duplicated diagnostics inside error: {doc}"
        );
        assert!(
            diags.iter().any(|d| d["severity"] == "error"),
            "command `{expected_command}` non-zero exit must have >= 1 error-severity diagnostic: {doc}"
        );
    }

    doc
}

#[test]
fn s1_canonical_envelope_schema_law() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();

    // 1. Clean & refused `check`, `fix`, `build`, `run`.
    let clean_dir = root.join("clean");
    std::fs::create_dir(&clean_dir).unwrap();
    std::fs::write(
        clean_dir.join("main.hirsel"),
        "pub fn main() -> Result[(), Exit] { Ok(()) }\n",
    )
    .unwrap();

    let clean_check = assert_envelope_law(
        &run_isolated(&clean_dir, &["check", ".", "--json"]),
        0,
        "check",
    );
    assert_eq!(clean_check["result"]["accepted"], true);
    assert_eq!(clean_check["diagnostics"], serde_json::json!([]));

    let clean_fix =
        assert_envelope_law(&run_isolated(&clean_dir, &["fix", ".", "--json"]), 0, "fix");
    assert_eq!(clean_fix["result"]["check"]["accepted"], true);
    assert_eq!(clean_fix["diagnostics"], serde_json::json!([]));

    let bad_dir = root.join("bad");
    std::fs::create_dir(&bad_dir).unwrap();
    std::fs::write(
        bad_dir.join("main.hirsel"),
        "pub fn main() -> Result[(), Exit] { Ok(()) }\npub fn broken() -> u64 { true }\n",
    )
    .unwrap();

    for (cmd, expected_code) in [
        ("check", "check_refused"),
        ("fix", "check_refused"),
        ("build", "build_refused"),
    ] {
        let doc = assert_envelope_law(&run_isolated(&bad_dir, &[cmd, ".", "--json"]), 1, cmd);
        assert_eq!(doc["error"]["code"], expected_code, "{cmd}: {doc}");
        let diag = &doc["diagnostics"][0];
        assert_eq!(diag["severity"], "error");
        assert_eq!(diag["rule"], "LANG-11");
        assert!(diag["explain"]["command"].as_str().is_some());
        assert!(diag["primary"]["end_line"].as_u64().is_some());
        assert!(diag["primary"]["end_column"].as_u64().is_some());
        assert!(diag["rendered"].as_str().is_some());
    }

    // `run --json` requires redirected guest streams on fd 3/4 before execution; without them
    // it refuses with exit 2 and a schema-valid v2 envelope.
    let run_no_fd = assert_envelope_law(&run_isolated(&bad_dir, &["run", ".", "--json"]), 2, "run");
    assert_eq!(run_no_fd["error"]["code"], "invalid_input");
    assert_eq!(run_no_fd["error"]["field"], "guest_streams");

    // 2. Package edit refusals (`add`, `update`, `remove`) on missing manifest / bad args.
    let empty_dir = root.join("empty");
    std::fs::create_dir(&empty_dir).unwrap();
    for (cmd, args) in [
        ("add", &["add", "std", "--json"][..]),
        ("update", &["update", "--json"][..]),
        ("remove", &["remove", "std", "--json"][..]),
    ] {
        assert_envelope_law(&run_isolated(&empty_dir, args), 2, cmd);
    }

    // 3. Operator commands (`deploy` missing manifest, `op get` invalid id).
    let deploy_missing = assert_envelope_law(
        &run_isolated(&empty_dir, &["deploy", "--json"]),
        2,
        "deploy",
    );
    assert_eq!(deploy_missing["error"]["field"], "manifest");

    let op_invalid = assert_envelope_law(
        &run_isolated(&empty_dir, &["op", "get", "not-an-op", "--json"]),
        2,
        "op get",
    );
    assert_eq!(op_invalid["error"]["code"], "invalid_input");

    // 4. Stale v1 saved plan MUST fail closed with `unsupported_envelope_version` (G-99).
    let v1_plan = root.join("v1-plan.json");
    std::fs::write(
        &v1_plan,
        r#"{"v":1,"command":"deploy","contract":"plan","exit":75,"operation":{"id":"host/0/0"}}"#,
    )
    .unwrap();
    let v1_arg = format!("@{}", v1_plan.display());
    let stale_op_get = assert_envelope_law(
        &run_isolated(&empty_dir, &["op", "get", &v1_arg, "--json"]),
        2,
        "op get",
    );
    assert_eq!(
        stale_op_get["error"]["code"],
        "unsupported_envelope_version"
    );
    let stale_op_decide = assert_envelope_law(
        &run_isolated(&empty_dir, &["op", "decide", &v1_arg, "--json"]),
        2,
        "op decide",
    );
    assert_eq!(
        stale_op_decide["error"]["code"],
        "unsupported_envelope_version"
    );

    // 5. `help --json`, `help check --json`, `version --json`, `toolchain show --json`.
    let help_all = assert_envelope_law(&run_isolated(&empty_dir, &["help", "--json"]), 0, "help");
    assert!(help_all["result"]["commands"].is_array());
    assert!(help_all["result"]["defs"].is_object());

    let help_check = assert_envelope_law(
        &run_isolated(&empty_dir, &["help", "check", "--json"]),
        0,
        "help",
    );
    assert_eq!(help_check["result"]["name"], "check");
    assert!(help_check["result"]["$defs"].is_object());

    let version = assert_envelope_law(
        &run_isolated(&empty_dir, &["version", "--json"]),
        0,
        "version",
    );
    assert!(version["result"]["version"].is_string());

    let tc_show = assert_envelope_law(
        &run_isolated(&empty_dir, &["toolchain", "show", "--json"]),
        2,
        "toolchain show",
    );
    assert_eq!(tc_show["error"]["code"], "invalid_input");

    // 6. Unknown command emits `invalid_input` + `RepairFact::UnknownCommand`.
    let unknown = assert_envelope_law(
        &run_isolated(&empty_dir, &["publsh", "--json"]),
        2,
        "publsh",
    );
    assert_eq!(unknown["error"]["code"], "invalid_input");
    assert_eq!(
        unknown["diagnostics"][0]["repair"]["kind"],
        "unknown_command"
    );
    assert_eq!(unknown["diagnostics"][0]["repair"]["suggestion"], "publish");

    // 7. Invalid UTF-8 argv with `--json` still emits a schema-valid v2 envelope.
    #[cfg(unix)]
    {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt;
        let bad_utf8 = OsStr::from_bytes(&[0xff, 0xfe]);
        let output = Command::new(hirsel_bin())
            .current_dir(&empty_dir)
            .env("XDG_RUNTIME_DIR", empty_dir.join(".xdg-run"))
            .env("XDG_CACHE_HOME", empty_dir.join(".xdg-cache"))
            .env("XDG_CONFIG_HOME", empty_dir.join(".xdg-config"))
            .arg("check")
            .arg(bad_utf8)
            .arg("--json")
            .output()
            .unwrap();
        let doc = assert_envelope_law(&output, 2, "check");
        assert_eq!(doc["error"]["code"], "invalid_input");
    }
}

#[test]
fn s2_registry_envelope_schema_law() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();

    // 1. `--help --json` for publish & registry commands emits canonical v2 `help` envelopes.
    for args in [
        &["publish", "--help", "--json"][..],
        &["registry", "keygen", "--help", "--json"],
        &["registry", "scope", "--help", "--json"],
        &["registry", "enroll", "--help", "--json"],
    ] {
        let doc = assert_envelope_law(&run_isolated(&root, args), 0, "help");
        assert_eq!(
            doc["result"]["result"]["v"], SCHEMA_VERSION,
            "{args:?}: {doc}"
        );
    }

    // 2. `registry keygen --json` success + refusal (already exists / missing operand).
    let key_path = root.join("owner.pem");
    let key_arg = key_path.to_str().unwrap();
    let created = assert_envelope_law(
        &run_isolated(&root, &["registry", "keygen", key_arg, "--json"]),
        0,
        "registry keygen",
    );
    assert_eq!(created["contract"], "execute");
    assert_eq!(created["outcome"]["effect"], "committed");
    assert_eq!(created["result"]["algorithm"], "ml-dsa-65");
    assert_eq!(created["diagnostics"], serde_json::json!([]));

    let duplicate = assert_envelope_law(
        &run_isolated(&root, &["registry", "keygen", key_arg, "--json"]),
        2,
        "registry keygen",
    );
    assert_eq!(duplicate["error"]["code"], "invalid_input");
    assert_eq!(duplicate["contract"], "execute");

    // 3. Usage / invalid / authority refusals across `publish` and every `registry *` command.
    let cases: &[(&str, &[&str], i32, &str, &str)] = &[
        (
            "publish",
            &["publish", "--json"],
            2,
            "submit",
            "invalid_input",
        ),
        (
            "publish",
            &["publish", "--dry-run", "--json"],
            2,
            "plan",
            "invalid_input",
        ),
        (
            "publish",
            &["publish", "--json", "--unknown-flag"],
            2,
            "submit",
            "invalid_input",
        ),
        (
            "registry keygen",
            &["registry", "keygen", "--json"],
            2,
            "execute",
            "invalid_input",
        ),
        (
            "registry scope",
            &["registry", "scope", "--json"],
            2,
            "read",
            "invalid_input",
        ),
        (
            "registry scope",
            &["registry", "scope", "not_a_scope", "--json"],
            2,
            "read",
            "invalid_input",
        ),
        (
            "registry whoami",
            &["registry", "whoami", "--key", "/nonexistent", "--json"],
            3,
            "read",
            "registry_authority",
        ),
        (
            "registry enroll",
            &["registry", "enroll", "--json"],
            2,
            "submit",
            "invalid_input",
        ),
        (
            "registry grant",
            &["registry", "grant", "--json"],
            2,
            "submit",
            "invalid_input",
        ),
        (
            "registry revoke",
            &["registry", "revoke", "--json"],
            2,
            "submit",
            "invalid_input",
        ),
        (
            "registry retire",
            &["registry", "retire", "--json"],
            2,
            "submit",
            "invalid_input",
        ),
        (
            "registry reinstate",
            &["registry", "reinstate", "--json"],
            2,
            "submit",
            "invalid_input",
        ),
        (
            "registry advise",
            &["registry", "advise", "--json"],
            2,
            "submit",
            "invalid_input",
        ),
        (
            "registry takedown",
            &["registry", "takedown", "--json"],
            2,
            "submit",
            "invalid_input",
        ),
        (
            "registry ci init",
            &["registry", "ci", "init", "--json"],
            2,
            "submit",
            "invalid_input",
        ),
        (
            "registry recover",
            &["registry", "recover", "--json"],
            2,
            "submit",
            "invalid_input",
        ),
        (
            "registry watch",
            &["registry", "watch", "--json"],
            2,
            "submit",
            "invalid_input",
        ),
    ];
    for &(expected_cmd, args, expected_exit, expected_contract, expected_code) in cases {
        let doc = assert_envelope_law(&run_isolated(&root, args), expected_exit, expected_cmd);
        assert_eq!(doc["contract"], expected_contract, "{args:?}: {doc}");
        assert_eq!(doc["error"]["code"], expected_code, "{args:?}: {doc}");
    }
}
