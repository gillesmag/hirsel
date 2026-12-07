use super::{
    Fixture, PUBLIC,
    diff_law::{dev_call_entry, dev_public_address, write_dev_diff_fixture},
};
use serde_json::Value;
use std::{
    fs,
    io::{BufRead, BufReader},
    os::unix::fs::PermissionsExt,
    process::{Command, Stdio},
};

fn run_json(fixture: &Fixture, args: &[&str]) -> (i32, Value) {
    let output = Command::new(&fixture.compiler)
        .args(args)
        .current_dir(fixture.law.dir.path())
        .env("XDG_RUNTIME_DIR", fixture.law.path("run"))
        .output()
        .unwrap();
    let code = output.status.code().unwrap_or(-1);
    let stdout = String::from_utf8(output.stdout).unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    let value: Value = serde_json::from_str(stdout.trim()).unwrap_or_else(|e| {
        panic!("invalid JSON from {args:?} (exit {code}): {e}\nstdout: {stdout}\nstderr: {stderr}")
    });
    (code, value)
}

#[test]
fn package_dev_calls_ring_and_replay_watch() {
    let fixture = Fixture::dedicated();
    write_dev_diff_fixture(&fixture);
    let mut dev = fixture.dev("calls-replay", &[]);
    dev.wait_for(PUBLIC);
    let address = dev_public_address(&dev);

    // 1. Seed key 0 (so dev_fixture_read succeeds) and invoke a Transact + a Query.
    dev_call_entry(
        &fixture,
        &address,
        "runner/dev_fixture_put_row",
        &["--k", "0", "--v", "10"],
    );
    dev_call_entry(
        &fixture,
        &address,
        "runner/dev_fixture_put_row",
        &["--k", "7", "--v", "70"],
    );
    dev_call_entry(&fixture, &address, "runner/dev_fixture_read", &[]);

    // 2. Verify `hirsel dev calls` captures all three calls and `.hirsel-dev/calls.ring` is 0o600.
    let (calls_code, calls_doc) = run_json(&fixture, &["dev", "calls", "runner", "--json"]);
    assert_eq!(calls_code, 0, "{calls_doc}");
    let calls = calls_doc["calls"].as_array().expect("calls array");
    assert!(
        calls.len() >= 3,
        "expected at least 3 captured calls, got: {calls_doc}"
    );
    let ring_path = fixture.law.path("runner/.hirsel-dev/calls.ring");
    let ring_mode = fs::metadata(&ring_path).unwrap().permissions().mode() & 0o777;
    assert_eq!(ring_mode, 0o600, "calls.ring must be owner-only 0o600");

    let transact_rec = calls
        .iter()
        .find(|c| {
            c["entry_path"]
                .as_str()
                .is_some_and(|p| p.ends_with("dev_fixture_put_row"))
                && c["args_json"]["k"] == 7
        })
        .unwrap_or_else(|| panic!("missing Transact call for k=7: {calls_doc}"));
    let transact_seq = transact_rec["seq"].as_u64().unwrap();
    assert_eq!(transact_rec["entry_kind"], "Transact");
    assert!(
        transact_rec["pre_call_version"].as_u64().is_some(),
        "expected pre_call_version: {transact_rec}"
    );

    let query_rec = calls
        .iter()
        .find(|c| {
            c["entry_path"]
                .as_str()
                .is_some_and(|p| p.ends_with("dev_fixture_read"))
        })
        .unwrap_or_else(|| panic!("missing Query call: {calls_doc}"));
    let query_seq = query_rec["seq"].as_u64().unwrap();
    assert_eq!(query_rec["entry_kind"], "Query");

    // 3. Replay the Transact call speculatively: returns Ok(70) + CoW diff adding key 7,
    //    while live Store stays completely untouched.
    let seq_arg = transact_seq.to_string();
    let (rep_code, rep_doc) = run_json(&fixture, &["dev", "replay", &seq_arg, "runner", "--json"]);
    assert_eq!(rep_code, 0, "{rep_doc}");
    assert_eq!(rep_doc["seq"], transact_seq);
    assert_eq!(rep_doc["entry_kind"], "Transact");
    assert!(
        rep_doc["new_value"]
            .as_str()
            .is_some_and(|v| v.contains("70")),
        "expected replayed value 70: {rep_doc}"
    );
    let diff = rep_doc["diff"].as_array().expect("replay diff array");
    assert!(
        diff.iter()
            .any(|d| d["collection"] == "dev_data" && d["kind"] == "added"),
        "expected added diff entry on dev_data at pre-call snapshot: {rep_doc}"
    );

    // 4. Replay the Query call (`last`): returns Answer(value: 10, ...).
    let (q_code, q_doc) = run_json(&fixture, &["dev", "replay", "last", "runner", "--json"]);
    assert_eq!(q_code, 0, "{q_doc}");
    assert_eq!(q_doc["seq"], query_seq);
    assert_eq!(q_doc["entry_kind"], "Query");
    assert!(
        q_doc["new_value"]
            .as_str()
            .is_some_and(|v| v.contains("10")),
        "expected replayed query value 10: {q_doc}"
    );

    // 5. Verify speculative replay refuses a Granted entry with tape-replay guidance.
    let granted_call = Command::new(&fixture.compiler)
        .args([
            "call",
            "--url",
            &format!("ws://{address}/hirsel"),
            "--credential-env",
            "HIRSEL_TEST_DEV_CRED",
            "--",
            "runner/dev_fixture_run",
            "0",
        ])
        .current_dir(fixture.law.dir.path())
        .env("HIRSEL_TEST_DEV_CRED", "414141414141414141")
        .output()
        .unwrap();
    let _ = granted_call;
    let (_, calls_after_granted) = run_json(&fixture, &["dev", "calls", "runner", "--json"]);
    if let Some(granted_rec) = calls_after_granted["calls"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|c| c["entry_kind"] == "Granted")
    {
        let g_seq = granted_rec["seq"].as_u64().unwrap().to_string();
        let (g_code, g_doc) = run_json(&fixture, &["dev", "replay", &g_seq, "runner", "--json"]);
        assert_eq!(g_code, 1, "Granted replay must be refused: {g_doc}");
        assert!(
            g_doc["refused"]
                .as_str()
                .is_some_and(|r| r.contains("Granted") && r.contains("tape replay")),
            "expected Granted tape-replay refusal: {g_doc}"
        );
    }

    // 6. `dev replay <seq> --watch --json`: emits line 1 (Ok(70)), then after editing
    //    `dev_fixture_put_row` to return `Ok(input.v + 1u64)` emits line 2 (Ok(71)).
    let mut watch_child = Command::new(&fixture.compiler)
        .args(["dev", "replay", &seq_arg, "runner", "--watch", "--json"])
        .current_dir(fixture.law.dir.path())
        .env("XDG_RUNTIME_DIR", fixture.law.path("run"))
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut reader = BufReader::new(watch_child.stdout.take().unwrap());
    let mut first_line = String::new();
    reader.read_line(&mut first_line).unwrap();
    let first_json: Value = serde_json::from_str(first_line.trim())
        .unwrap_or_else(|e| panic!("invalid watch line 1 `{first_line}`: {e}"));
    assert!(
        first_json["new_value"]
            .as_str()
            .is_some_and(|v| v.contains("70")),
        "expected initial watch value 70: {first_json}"
    );

    let place_path = fixture.law.path("runner/dev_place.hirsel");
    let before_src = fs::read_to_string(&place_path).unwrap();
    let edited_src = before_src.replacen("    Ok(input.v)\n", "    Ok(input.v + 1u64)\n", 1);
    assert_ne!(before_src, edited_src, "dev_fixture_put_row body moved");
    fs::write(&place_path, edited_src).unwrap();

    let mut second_line = String::new();
    reader.read_line(&mut second_line).unwrap();
    let second_json: Value = serde_json::from_str(second_line.trim())
        .unwrap_or_else(|e| panic!("invalid watch line 2 `{second_line}`: {e}"));
    assert_eq!(second_json["seq"], transact_seq);
    assert!(
        second_json["new_value"]
            .as_str()
            .is_some_and(|v| v.contains("71")),
        "expected updated watch value 71 after source edit: {second_json}"
    );

    let _ = watch_child.kill();
    let _ = watch_child.wait();

    // 7. Wait for the edited generation to finish swapping, then verify the live
    //    Store still has exactly the 2 committed rows (k=0, k=7) — zero mutation.
    let wait_out = Command::new(&fixture.compiler)
        .args(["dev", "wait", "runner"])
        .current_dir(fixture.law.dir.path())
        .env("XDG_RUNTIME_DIR", fixture.law.path("run"))
        .output()
        .unwrap();
    assert!(
        wait_out.status.success(),
        "dev wait failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&wait_out.stdout),
        String::from_utf8_lossy(&wait_out.stderr)
    );
    let (count_code, count_doc) = run_json(
        &fixture,
        &[
            "eval",
            "--dev",
            "--in-package",
            "runner",
            "--json",
            "desk.count(db, \"dev_data\")",
        ],
    );
    assert_eq!(count_code, 0, "{count_doc}");
    assert_eq!(count_doc["value"], "Ok(2)");

    dev.stop();
}
