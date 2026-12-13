use super::{
    Fixture, PUBLIC,
    diff_law::{dev_call_entry, dev_public_address, write_dev_diff_fixture},
};
use serde_json::{Value, json};
use std::{
    fs,
    io::{BufRead, BufReader},
    os::unix::fs::PermissionsExt,
    path::Path,
    process::{Child, ChildStdout, Command, Stdio},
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

    let seq_arg = transact_seq.to_string();
    let (rep_code, rep_doc) = run_json(&fixture, &["dev", "replay", &seq_arg, "runner", "--json"]);
    assert_eq!(rep_code, 0, "{rep_doc}");
    assert_eq!(rep_doc["seq"], transact_seq);
    assert_eq!(rep_doc["mode"], "exact");
    assert_eq!(rep_doc["requested_head"], transact_rec["pre_call_version"]);
    assert_eq!(rep_doc["effective_head"], transact_rec["pre_call_version"]);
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
    assert_eq!(second_json["mode"], "exact");
    assert_eq!(
        second_json["requested_head"],
        transact_rec["pre_call_version"]
    );
    assert_eq!(second_json["effective_head"], Value::Null);
    assert!(
        second_json["refused"]
            .as_str()
            .is_some_and(|r| r.contains("BelowFloor") && r.contains("--latest")),
        "a restarted Place no longer holds the pre-call head: {second_json}"
    );
    assert_eq!(watch_child.wait().unwrap().code(), Some(1));
    let (code, edited) = run_json(
        &fixture,
        &["dev", "replay", &seq_arg, "runner", "--latest", "--json"],
    );
    assert_eq!(code, 0, "{edited}");
    assert_eq!(edited["mode"], "latest");
    assert!(
        edited["new_value"]
            .as_str()
            .is_some_and(|v| v.contains("71")),
        "{edited}"
    );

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

fn line_json(reader: &mut BufReader<ChildStdout>) -> Value {
    let mut line = String::new();
    reader.read_line(&mut line).unwrap();
    serde_json::from_str(line.trim())
        .unwrap_or_else(|e| panic!("invalid replay line `{line}`: {e}"))
}

fn line_text(reader: &mut BufReader<ChildStdout>) -> String {
    let mut line = String::new();
    reader.read_line(&mut line).unwrap();
    line
}

fn replay_child(
    cwd: &Path,
    compiler: &Path,
    run: &Path,
    args: &[&str],
) -> (Child, BufReader<ChildStdout>) {
    let mut child = Command::new(compiler)
        .args(["dev", "replay"])
        .args(args)
        .current_dir(cwd)
        .env("XDG_RUNTIME_DIR", run)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let reader = BufReader::new(child.stdout.take().unwrap());
    (child, reader)
}

fn edit_source(path: &Path, from: &str, to: &str) {
    let before = fs::read_to_string(path).unwrap();
    let after = before.replacen(from, to, 1);
    assert_ne!(before, after, "`{from}` moved in {}", path.display());
    fs::write(path, after).unwrap();
}

#[test]
fn dev_replay_refuses_an_evicted_head_unless_latest_is_requested() {
    let fixture = Fixture::dedicated();
    write_dev_diff_fixture(&fixture);
    let mut dev = fixture.dev(
        "replay-floor",
        &["--fresh", "--set", "host.dev.desk.timeline_bytes=2048"],
    );
    dev.wait_for(PUBLIC);
    let address = dev_public_address(&dev);
    for k in 1u64..=12u64 {
        let (ks, vs) = (k.to_string(), (k * 10).to_string());
        dev_call_entry(
            &fixture,
            &address,
            "runner/dev_fixture_put_row",
            &["--k", &ks, "--v", &vs],
        );
    }
    let (_, calls_doc) = run_json(&fixture, &["dev", "calls", "runner", "--json"]);
    let calls = calls_doc["calls"].as_array().unwrap();
    let first = calls
        .iter()
        .find(|c| c["args_json"]["k"] == 1)
        .unwrap_or_else(|| panic!("missing the k=1 call: {calls_doc}"));
    let seq = first["seq"].as_u64().unwrap().to_string();
    let requested = first["pre_call_version"].as_u64().unwrap();
    // The session's own commit replies name the latest head, independent of the desk.
    let latest = calls
        .iter()
        .filter_map(|c| c["post_call_version"].as_u64())
        .max()
        .unwrap();
    assert!(latest > requested, "{calls_doc}");

    let (code, refused) = run_json(&fixture, &["dev", "replay", &seq, "runner", "--json"]);
    assert_eq!(code, 1, "{refused}");
    assert_eq!(refused["mode"], "exact");
    assert_eq!(refused["requested_head"], requested);
    assert_eq!(refused["effective_head"], Value::Null);
    assert!(refused.get("new_value").is_none(), "{refused}");
    let reason = refused["refused"].as_str().unwrap();
    assert!(
        reason.starts_with("exact replay unavailable: ")
            && reason.contains("BelowFloor")
            && reason.contains("--latest"),
        "{refused}"
    );
    let human = Command::new(&fixture.compiler)
        .args(["dev", "replay", &seq, "runner"])
        .current_dir(fixture.law.dir.path())
        .env("XDG_RUNTIME_DIR", fixture.law.path("run"))
        .output()
        .unwrap();
    assert_eq!(human.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&human.stdout).starts_with("refused: exact replay unavailable: "),
        "{}",
        String::from_utf8_lossy(&human.stdout)
    );

    let (code, doc) = run_json(
        &fixture,
        &["dev", "replay", &seq, "runner", "--latest", "--json"],
    );
    assert_eq!(code, 0, "{doc}");
    assert_eq!(doc["mode"], "latest");
    assert_eq!(doc["requested_head"], requested);
    assert_eq!(doc["effective_head"], latest);
    assert!(
        doc["new_value"].as_str().is_some_and(|v| v.contains("10")),
        "{doc}"
    );

    let cwd = fixture.law.dir.path();
    let run = fixture.law.path("run");
    let source = fixture.law.path("runner/dev_place.hirsel");
    let watch = [seq.as_str(), "runner", "--latest", "--watch"];
    let (mut machine, mut lines) = replay_child(
        cwd,
        &fixture.compiler,
        &run,
        &[&watch[..], &["--json"]].concat(),
    );
    let (mut human, mut text) = replay_child(cwd, &fixture.compiler, &run, &watch);
    let heads = format!("requested v{requested} effective v{latest} (latest)");
    let one = line_json(&mut lines);
    assert_eq!(
        (&one["requested_head"], &one["effective_head"]),
        (&json!(requested), &json!(latest))
    );
    assert!(
        one["new_value"].as_str().is_some_and(|v| v.contains("10")),
        "{one}"
    );
    let one = line_text(&mut text);
    assert!(one.contains(&heads) && one.contains("10"), "{one}");

    edit_source(&source, "    Ok(input.v)\n", "    Ok(input.v + 1u64)\n");
    let two = line_json(&mut lines);
    assert_eq!(two["requested_head"], requested);
    assert_eq!(two["mode"], "latest");
    assert!(
        two["new_value"].as_str().is_some_and(|v| v.contains("11")),
        "{two}"
    );
    let two_text = line_text(&mut text);
    // A live call after the replays observes the head the restarted Place serves; replays
    // left it unmoved, and activating the edit committed past the pre-edit latest.
    dev_call_entry(
        &fixture,
        &address,
        "runner/dev_fixture_put_row",
        &["--k", "13", "--v", "130"],
    );
    let (_, calls_doc) = run_json(&fixture, &["dev", "calls", "runner", "--json"]);
    let probe = calls_doc["calls"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["args_json"]["k"] == 13)
        .unwrap();
    let after = probe["pre_call_version"].as_u64().unwrap();
    assert!(after > latest, "{probe}");
    assert_eq!(two["effective_head"], after);
    let heads = format!("requested v{requested} effective v{after} (latest)");
    assert!(
        two_text.contains(&heads) && two_text.contains("11"),
        "{two_text}"
    );
    for child in [&mut machine, &mut human] {
        let _ = child.kill();
        let _ = child.wait();
    }
    dev.stop();
}
