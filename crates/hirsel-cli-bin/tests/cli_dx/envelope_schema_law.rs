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
    let line = out.strip_suffix('\n').filter(|line| !line.contains('\n'));
    let line = line.unwrap_or_else(|| {
        panic!(
            "command `{expected_command}` must emit exactly one JSON line on stdout\nstdout:\n{out}\nstderr:\n{err}"
        )
    });
    let doc: Value = serde_json::from_str(line).unwrap_or_else(|e| {
        panic!("command `{expected_command}` emitted invalid JSON ({e}):\n{out}\nstderr:\n{err}")
    });

    assert_envelope_document(&doc, expected_exit, expected_command);
    doc
}

fn assert_envelope_document(doc: &Value, expected_exit: i32, expected_command: &str) {
    // 1. Draft 2020-12 schema oracle.
    hirsel_envelope::schema::validate_envelope(doc).unwrap_or_else(|e| {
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
    if typed.exit_class != hirsel_envelope::ExitClass::Forwarded {
        assert_eq!(typed.exit_class.code(), expected_exit, "{doc}");
    }
    if let Some(error) = &typed.error {
        assert_eq!(typed.exit_class, error.exit_class, "{doc}");
    }
    assert_eq!(&serde_json::to_value(&typed).unwrap(), doc);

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
}

fn assert_stream_law(output: &Output, expected_exit: i32, command: &str) -> Value {
    assert_eq!(output.status.code(), Some(expected_exit), "{output:?}");
    let records = stdout(output);
    assert!(records.ends_with('\n'), "{command}: {output:?}");
    let mut lines = records.lines().peekable();
    while let Some(line) = lines.next() {
        let doc: Value =
            serde_json::from_str(line).unwrap_or_else(|error| panic!("{command}: {error}: {line}"));
        hirsel_envelope::schema::validate_stream_record(&doc)
            .unwrap_or_else(|errors| panic!("{command}: {errors:?}: {doc}"));
        let record: hirsel_envelope::StreamRecord = serde_json::from_value(doc.clone()).unwrap();
        assert_eq!(serde_json::to_value(&record).unwrap(), doc);
        let end = record.kind == hirsel_envelope::StreamKind::End;
        assert_eq!(end, lines.peek().is_none(), "{command}: {records}");
        if end {
            assert_envelope_document(&record.payload, expected_exit, command);
            return record.payload;
        }
    }
    panic!("{command}: no terminal record: {output:?}");
}

#[path = "envelope_schema_law/inventory.rs"]
mod inventory;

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

#[test]
fn s3_test_envelope_schema_law() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();

    // 1. `test --help --json` declares the execute contract and v2 schema.
    let help = assert_envelope_law(
        &run_isolated(&root, &["test", "--help", "--json"]),
        0,
        "help",
    );
    assert_eq!(help["result"]["name"], "test");
    assert_eq!(help["result"]["result"]["contract"], "execute");
    assert_eq!(help["result"]["result"]["v"], SCHEMA_VERSION);

    // 2. Single-package fixture: list, explain, eval pass, eval fail (structured diagnostics), no-tests.
    let pkg = root.join("pkg");
    std::fs::create_dir(&pkg).unwrap();
    std::fs::write(
        pkg.join("hirsel.hcfg"),
        "pkg_v1.Package(\n    name: \"local/s3\",\n    version: \"1.0.0\",\n    min_hirsel: \"0.4.4\",\n    charge: ChargeV1,\n    sources: [(\"main.hirsel\", \"main\")],\n    dependencies: [],\n    tests: Some(Tests(\n        sources: [(\"checks.hirsel\", \"checks\")],\n        root_limit: Some(67108864),\n        grants: [],\n        runs: [],\n    )),\n)\n",
    )
    .unwrap();
    std::fs::write(pkg.join("main.hirsel"), "pub fn one() -> u64 { 1u64 }\n").unwrap();
    std::fs::write(
        pkg.join("checks.hirsel"),
        "@test\nfn passes() -> Result[(), ()] { Ok(()) }\n\
         @test\nfn fails_real() -> Result[(), ()] { fail(\"real_eval_boom\") }\n",
    )
    .unwrap();

    let listed = assert_envelope_law(
        &run_isolated(&pkg, &["test", ".", "--list", "--json"]),
        0,
        "test",
    );
    assert_eq!(listed["contract"], "read");
    assert_eq!(listed["outcome"]["kind"], "Listed");
    assert_eq!(listed["result"]["mode"], "list");
    assert_eq!(listed["result"]["tests"].as_array().unwrap().len(), 2);

    let bad_explain = assert_envelope_law(
        &run_isolated(
            &pkg,
            &["test", ".", "--backend", "eval", "--explain", "--json"],
        ),
        2,
        "test",
    );
    assert_eq!(bad_explain["error"]["code"], "invalid_input");

    let dummy_rt = root.join("dummy-rt.a");
    std::fs::write(&dummy_rt, b"!<arch>\n").unwrap();
    let explained = assert_envelope_law(
        &run_isolated(
            &pkg,
            &[
                "test",
                ".",
                "--explain",
                "--runtime",
                dummy_rt.to_str().unwrap(),
                "--cc",
                "/bin/true",
                "--json",
            ],
        ),
        1,
        "test",
    );
    assert_eq!(explained["contract"], "read");
    assert_eq!(explained["error"]["code"], "test_failed");
    assert!(explained["result"]["snapshot"].is_string());
    assert_eq!(explained["diagnostics"].as_array().unwrap().len(), 2);

    let eval_pass = assert_envelope_law(
        &run_isolated(
            &pkg,
            &[
                "test",
                ".",
                "--backend",
                "eval",
                "--exact",
                "local/s3@1/checks/passes",
                "--json",
            ],
        ),
        0,
        "test",
    );
    assert_eq!(eval_pass["contract"], "execute");
    assert_eq!(eval_pass["outcome"]["kind"], "Passed");
    assert_eq!(eval_pass["diagnostics"], serde_json::json!([]));
    assert_eq!(eval_pass["result"]["passed"], true);

    let eval_fail = assert_envelope_law(
        &run_isolated(
            &pkg,
            &[
                "test",
                ".",
                "--backend",
                "eval",
                "--exact",
                "local/s3@1/checks/fails_real",
                "--json",
            ],
        ),
        1,
        "test",
    );
    assert_eq!(eval_fail["contract"], "execute");
    assert_eq!(eval_fail["error"]["code"], "test_failed");
    assert_eq!(eval_fail["result"]["passed"], false);
    assert_eq!(eval_fail["result"]["tests"][0]["failure"]["kind"], "Fail");
    assert_eq!(
        eval_fail["result"]["tests"][0]["failure"]["detail"],
        "real_eval_boom"
    );
    let diag = &eval_fail["diagnostics"][0];
    assert_eq!(diag["code"], "runtime_failure");
    assert_eq!(diag["kind"], "runtime");
    assert_eq!(diag["cause_chain"][0]["kind"], "fail");
    assert_eq!(diag["cause_chain"][0]["message"], "real_eval_boom");
    assert!(diag["primary"]["line"].as_u64().is_some());

    // 3. No tests -> exit 2 with `no_tests`.
    let empty_pkg = root.join("empty_pkg");
    std::fs::create_dir(&empty_pkg).unwrap();
    std::fs::write(
        empty_pkg.join("hirsel.hcfg"),
        "pkg_v1.Package(\n    name: \"local/empty\",\n    version: \"1.0.0\",\n    min_hirsel: \"0.4.4\",\n    charge: ChargeV1,\n    sources: [(\"main.hirsel\", \"main\")],\n    dependencies: [],\n    tests: Some(Tests(\n        sources: [(\"checks.hirsel\", \"checks\")],\n        root_limit: Some(67108864),\n        grants: [],\n        runs: [],\n    )),\n)\n",
    )
    .unwrap();
    std::fs::write(
        empty_pkg.join("main.hirsel"),
        "pub fn one() -> u64 { 1u64 }\n",
    )
    .unwrap();
    std::fs::write(
        empty_pkg.join("checks.hirsel"),
        "fn helper() -> u64 { 1u64 }\n",
    )
    .unwrap();
    let no_tests = assert_envelope_law(
        &run_isolated(&empty_pkg, &["test", ".", "--backend", "eval", "--json"]),
        2,
        "test",
    );
    assert_eq!(no_tests["error"]["code"], "no_tests");

    // 4. Workspace `--list` and `--backend eval` run envelopes.
    let ws = root.join("ws");
    std::fs::create_dir(&ws).unwrap();
    std::fs::write(
        ws.join("hirsel.hcfg"),
        "pkg_v1.Workspace(members: [\"m\"])\n",
    )
    .unwrap();
    let m = ws.join("m");
    std::fs::create_dir(&m).unwrap();
    std::fs::write(
        m.join("hirsel.hcfg"),
        "pkg_v1.Package(\n    name: \"local/m\",\n    version: \"1.0.0\",\n    min_hirsel: \"0.4.4\",\n    charge: ChargeV1,\n    sources: [(\"main.hirsel\", \"main\")],\n    dependencies: [],\n    tests: Some(Tests(\n        sources: [(\"checks.hirsel\", \"checks\")],\n        root_limit: Some(67108864),\n        grants: [],\n        runs: [],\n    )),\n)\n",
    )
    .unwrap();
    std::fs::write(m.join("main.hirsel"), "pub fn one() -> u64 { 1u64 }\n").unwrap();
    std::fs::write(
        m.join("checks.hirsel"),
        "@test\nfn ok_case() -> Result[(), ()] { Ok(()) }\n",
    )
    .unwrap();

    let ws_list = assert_envelope_law(
        &run_isolated(&ws, &["test", "--workspace", ".", "--list", "--json"]),
        0,
        "test",
    );
    assert_eq!(ws_list["contract"], "read");
    assert_eq!(ws_list["result"]["mode"], "list");
    assert_eq!(ws_list["result"]["members"].as_array().unwrap().len(), 1);

    let ws_run = assert_envelope_law(
        &run_isolated(
            &ws,
            &["test", "--workspace", ".", "--backend", "eval", "--json"],
        ),
        0,
        "test",
    );
    assert_eq!(ws_run["contract"], "execute");
    assert_eq!(ws_run["result"]["mode"], "run");
    assert_eq!(ws_run["result"]["passed"], true);
}

#[test]
fn s5_stream_and_helper_envelope_schema_law() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    for (name, args) in [
        ("dev", &["dev", "--not-an-option", "--json"][..]),
        ("logs", &["logs", "--not-an-option", "--json"]),
        ("dev trace", &["dev", "trace", "missing", "--json"]),
    ] {
        let output = run_isolated(root, args);
        assert_stream_law(&output, 2, name);
    }
    for (name, args, exit) in [
        (
            "store rows",
            &["store", "rows", "missing", "users", "--json"][..],
            2,
        ),
        (
            "store diff",
            &[
                "store",
                "diff",
                ".",
                "--from",
                "version:0,1",
                "--to",
                "latest",
                "--json",
            ],
            1,
        ),
        ("store export", &["store", "export", ".", "--json"], 2),
        ("fleet status", &["fleet", "status", "--json"], 2),
        (
            "fleet drain",
            &["fleet", "drain", "bad-node", "--state", ".", "--json"],
            2,
        ),
        ("fleet remove", &["fleet", "remove", "--json"], 2),
        (
            "fleet restore-source",
            &["fleet", "restore-source", "--json"],
            2,
        ),
        ("fleet invite", &["fleet", "invite", "--json"], 2),
        (
            "fleet revoke",
            &["fleet", "revoke", "--state", ".", "--json"],
            2,
        ),
        ("fleet sim", &["fleet", "sim", "--hosts", "0", "--json"], 2),
    ] {
        let output = run_isolated(root, args);
        assert_envelope_law(&output, exit, name);
        assert!(output.stderr.is_empty(), "{name}: {output:?}");
    }
    let output = run_isolated(
        root,
        &["fleet", "dev", "status", "--state", "unused", "--json"],
    );
    assert_eq!(
        assert_envelope_law(&output, 0, "fleet dev")["result"]["running"],
        false
    );

    // Exercise the real CLI/installation/helper boundary without a Fleet controller.
    use std::{fs, os::unix::fs::PermissionsExt};
    fs::set_permissions(root, fs::Permissions::from_mode(0o700)).unwrap();
    let compiler = root.join("hirsel");
    fs::copy(hirsel_bin(), &compiler).unwrap();
    super::write_registration(
        &root.join("hirsel-core-toolchain.json"),
        serde_json::json!([]),
        serde_json::json!({}),
    );
    let libexec = root.join("libexec/hirsel");
    fs::create_dir_all(&libexec).unwrap();
    let helper = |name: &str, body: &str| {
        let path = libexec.join(name);
        fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
    };
    helper(
        "fleet_ask",
        r#"if [ "$1" = drain ]; then printf 'controller not ready\n' >&2; exit 75; fi
if [ "$1" = revoke ] && [ "$3" != 3 ]; then exit 64; fi
printf '{"verb":"%s","format":"%s"}\n' "$1" "$2""#,
    );
    helper("fleet_sim", r#"printf '{"hosts":1}\n'"#);
    let run = |args: &[&str]| {
        Command::new(&compiler)
            .current_dir(root)
            .args(args)
            .arg("--json")
            .output()
            .unwrap()
    };
    for verb in ["status", "invite", "remove", "revoke"] {
        let mut args = vec!["fleet", verb, "--state", "."];
        if verb == "remove" {
            args.extend(["--place", "1"]);
        }
        if verb == "revoke" {
            args.push("3");
        }
        let out = run(&args);
        let reply = assert_envelope_law(&out, 0, &format!("fleet {verb}"));
        assert_eq!(
            reply["result"],
            serde_json::json!({"verb": verb, "format": "json"})
        );
    }
    let out = run(&["fleet", "drain", "1", "--state", ".", "--wait=1s"]);
    let refusal = assert_envelope_law(&out, 75, "fleet drain");
    assert_eq!(refusal["contract"], "wait");
    assert_eq!(refusal["error"]["message"], "controller not ready");
    assert!(out.stderr.is_empty());
    let sim = run(&["fleet", "sim"]);
    assert_eq!(
        assert_envelope_law(&sim, 0, "fleet sim")["result"]["hosts"],
        1
    );
    let placement = Command::new(&compiler)
        .current_dir(root)
        .args(["fleet", "sim", "--placement"])
        .output()
        .unwrap();
    assert_eq!(
        assert_envelope_law(&placement, 0, "fleet sim")["result"]["hosts"],
        1
    );
}

#[test]
fn s4_finite_commands_envelope_schema_law() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();

    let pkg = root.join("pkg");
    std::fs::create_dir(&pkg).unwrap();
    let manifest = "pkg_v1.Package(\n    name: \"local/s4\",\n    version: \"1.0.0\",\n    min_hirsel: \"0.4.4\",\n    charge: ChargeV1,\n    sources: [(\"main.hirsel\", \"main\")],\n    dependencies: [],\n)\n";
    std::fs::write(pkg.join("hirsel.hcfg"), manifest).unwrap();
    std::fs::write(pkg.join("main.hirsel"), "pub fn one() -> u64 { 1u64 }\n").unwrap();

    // env, cache info/stats, vendor info
    let env_doc = assert_envelope_law(&run_isolated(&pkg, &["env", "--json"]), 0, "env");
    assert_eq!(env_doc["contract"], "read");
    assert!(env_doc["result"]["version"].is_string());

    let cache_info = assert_envelope_law(
        &run_isolated(&pkg, &["cache", "info", "--json"]),
        0,
        "cache info",
    );
    assert_eq!(cache_info["contract"], "read");
    assert!(cache_info["result"]["restore_prefix"].is_string());

    let cache_stats = assert_envelope_law(
        &run_isolated(&pkg, &["cache", "stats", "--json"]),
        0,
        "cache stats",
    );
    assert_eq!(cache_stats["contract"], "read");
    assert!(cache_stats["result"]["store"].is_object());

    let vendor_info = assert_envelope_law(
        &run_isolated(&pkg, &["vendor", "info", ".", "--json"]),
        0,
        "vendor info",
    );
    assert_eq!(vendor_info["contract"], "read");
    assert_eq!(vendor_info["result"]["schema"], 1);
    assert_eq!(vendor_info["result"]["skip"], "no-lock");

    // explain variants + unknown rule refusal
    for args in [
        &["explain", "LANG-7", "--json"][..],
        &["explain", "--list", "--json"],
        &["explain", "debug-lines", "--json"],
        &["explain", "primer", "--json"],
        &["explain", "json", "--json"],
    ] {
        let doc = assert_envelope_law(&run_isolated(&pkg, args), 0, "explain");
        assert_eq!(doc["contract"], "read");
    }
    let explain_bad = assert_envelope_law(
        &run_isolated(&pkg, &["explain", "UNKNOWN-999", "--json"]),
        2,
        "explain",
    );
    assert_eq!(explain_bad["error"]["code"], "invalid_input");

    // inspect --interface + audit
    let inspect_doc = assert_envelope_law(
        &run_isolated(&pkg, &["inspect", ".", "--interface", "--json"]),
        0,
        "inspect",
    );
    assert_eq!(inspect_doc["contract"], "read");
    assert_eq!(inspect_doc["result"]["version"], 1);

    let audit_doc = assert_envelope_law(&run_isolated(&pkg, &["audit", ".", "--json"]), 0, "audit");
    assert_eq!(audit_doc["contract"], "read");
    assert_eq!(audit_doc["result"]["packages"], serde_json::json!([]));

    // config export + data check (valid, invalid, unresolved)
    let exported = assert_envelope_law(
        &run_isolated(&pkg, &["config", "export", "hirsel.hcfg", "--json"]),
        0,
        "config export",
    );
    assert_eq!(exported["contract"], "read");
    assert_eq!(exported["result"]["value"]["name"], "local/s4");

    let valid_data = assert_envelope_law(
        &run_isolated(&pkg, &["data", "check", "hirsel.hcfg", "--json"]),
        0,
        "data check",
    );
    assert_eq!(valid_data["result"]["verdict"], "valid");

    let bad_hcfg = root.join("bad.hcfg");
    std::fs::write(&bad_hcfg, "pkg_v1.Package(name: 123)\n").unwrap();
    let invalid_data = assert_envelope_law(
        &run_isolated(
            root,
            &["data", "check", bad_hcfg.to_str().unwrap(), "--json"],
        ),
        1,
        "data check",
    );
    assert_eq!(invalid_data["error"]["code"], "data_invalid");
    assert!(!invalid_data["diagnostics"].as_array().unwrap().is_empty());

    let unknown_root = root.join("custom.hcfg");
    std::fs::write(&unknown_root, "custom_v1.Thing()\n").unwrap();
    let unresolved = assert_envelope_law(
        &run_isolated(
            root,
            &["data", "check", unknown_root.to_str().unwrap(), "--json"],
        ),
        4,
        "data check",
    );
    assert_eq!(unresolved["error"]["code"], "data_root_unresolved");

    // Refusal envelopes on remaining R4 commands
    for (args, expected_exit, expected_cmd) in [
        (
            &["secret", "status", "--state", "missing", "--json"][..],
            2,
            "secret status",
        ),
        (&["front", "add", "--json"][..], 2, "front add"),
        (&["host", "operators", "--json"][..], 2, "host operators"),
        (
            &["host", "operators", "revoke", "bad", "--json"][..],
            2,
            "host operators revoke",
        ),
        (
            &["coverage", "merge", "missing.json", "--json"][..],
            1,
            "coverage merge",
        ),
        (
            &["coverage", "diff", "a.json", "b.json", "--json"][..],
            1,
            "coverage diff",
        ),
        (&["sdk", "json", "missing-exe"][..], 2, "sdk json"),
        (
            &["core-product", "--runtime", "missing.a", "--json"][..],
            2,
            "core-product",
        ),
        (
            &["std-product", "--runtime", "missing.a", "--json"][..],
            2,
            "std-product",
        ),
        (
            &["prof", "summary", "missing.hprof", "--json"][..],
            2,
            "prof summary",
        ),
    ] {
        assert_envelope_law(&run_isolated(root, args), expected_exit, expected_cmd);
    }
}
