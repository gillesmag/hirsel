use super::{Dev, FIXTURE, Fixture, PUBLIC};
use std::{fs, process::Command};

pub(super) fn write_dev_diff_fixture(fixture: &Fixture) {
    let mut source = FIXTURE.to_owned();
    let transact_fns = r#"
type DevPutInput: codec + send {
    k: u64,
    v: u64
}

type DevSwapInput: codec + send {
    k: u64,
    v: u64,
    del: u64
}

fn dev_fixture_put_row(
    mut tx: store.Tx,
    h: DevFixtureTables,
    _caller: Caller,
    take input: DevPutInput,
) -> Result[u64, ()] {
    result.unwrap(store.put(mut tx, h.data, input.k, input.v))
    Ok(input.v)
}

fn dev_fixture_swap_rows(
    mut tx: store.Tx,
    h: DevFixtureTables,
    _caller: Caller,
    take input: DevSwapInput,
) -> Result[u64, ()] {
    result.unwrap(store.put(mut tx, h.data, input.k, input.v))
    let _ = result.unwrap(store.delete(mut tx, h.data, input.del))
    Ok(input.v)
}
"#;
    let reg_anchor = "    granted(mut target_registry, code.describe(dev_fixture_run), 131072u64, DEFAULT_STEPS)";
    let reg_replace = r#"    transact_unrecovered(mut target_registry, code.describe(dev_fixture_put_row), 65536u64, DEFAULT_STEPS)?
    transact_unrecovered(mut target_registry, code.describe(dev_fixture_swap_rows), 65536u64, DEFAULT_STEPS)?
    granted(mut target_registry, code.describe(dev_fixture_run), 131072u64, DEFAULT_STEPS)"#;
    assert!(
        source.contains(reg_anchor),
        "dev fixture registration anchor moved"
    );
    source = source.replace(reg_anchor, reg_replace);
    source.push_str(transact_fns);
    fixture.law.write("runner/dev_place.hirsel", source);
}

pub(super) fn dev_public_address(dev: &Dev) -> String {
    let stdout = fs::read_to_string(&dev.output).unwrap();
    stdout
        .lines()
        .find_map(|line| line.strip_prefix(PUBLIC))
        .and_then(|rest| rest.strip_suffix(" place=runner"))
        .unwrap()
        .to_owned()
}

pub(super) fn dev_call_entry(
    fixture: &Fixture,
    address: &str,
    entry: &str,
    args: &[&str],
) -> serde_json::Value {
    let mut cmd = Command::new(&fixture.compiler);
    cmd.args([
        "call",
        "--url",
        &format!("ws://{address}/hirsel"),
        "--credential-env",
        "HIRSEL_TEST_DEV_CRED",
        "--",
        entry,
    ])
    .args(args)
    .current_dir(fixture.law.dir.path())
    // `hirsel call` sends `Authorization: Bearer <bytes>` and `dev_fixture_caller` requires 16 bytes total (7 + 9).
    .env("HIRSEL_TEST_DEV_CRED", "414141414141414141");
    let output = cmd.output().unwrap();
    assert!(
        output.status.success(),
        "call {entry} {args:?} failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8(output.stdout).unwrap();
    serde_json::from_str(stdout.lines().last().unwrap()).unwrap()
}

#[test]
fn package_dev_store_diff_last_and_out_of_window_refusal() {
    let fixture = Fixture::new();
    write_dev_diff_fixture(&fixture);

    // 1. --last diff: after one transact inserting row X (20 -> 200) and deleting row Y (10 -> 100),
    //    `store diff dev:runner --last` lists exactly +X and -Y in dev_data.
    let mut dev = fixture.dev("diff-last", &[]);
    dev.wait_for(PUBLIC);
    let address = dev_public_address(&dev);

    dev_call_entry(
        &fixture,
        &address,
        "runner/dev_fixture_put_row",
        &["--k", "10", "--v", "100"],
    );
    dev_call_entry(
        &fixture,
        &address,
        "runner/dev_fixture_swap_rows",
        &["--k", "20", "--v", "200", "--del", "10"],
    );

    let diff_last = Command::new(&fixture.compiler)
        .args(["store", "diff", "dev:runner", "--last", "dev_data"])
        .current_dir(fixture.law.dir.path())
        .env("XDG_RUNTIME_DIR", fixture.law.path("run"))
        .output()
        .unwrap();
    assert!(
        diff_last.status.success(),
        "store diff --last failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&diff_last.stdout),
        String::from_utf8_lossy(&diff_last.stderr)
    );
    let last_lines: Vec<&str> = std::str::from_utf8(&diff_last.stdout)
        .unwrap()
        .lines()
        .collect();
    assert_eq!(
        last_lines,
        vec!["removed 10 \"100\"", "added 20 \"200\""],
        "unexpected --last diff lines: {last_lines:?}"
    );
    let machine = |args: &[&str], expected: i32| -> serde_json::Value {
        let output = Command::new(&fixture.compiler)
            .arg("store")
            .args(args)
            .arg("--json")
            .current_dir(fixture.law.dir.path())
            .env("XDG_RUNTIME_DIR", fixture.law.path("run"))
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(expected), "{output:?}");
        assert!(output.stderr.is_empty(), "{output:?}");
        let doc: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        hirsel_envelope::schema::validate_envelope(&doc).unwrap();
        assert_eq!(doc["command"], format!("store {}", args[0]));
        assert_eq!(doc["exit"], expected);
        doc
    };
    let diff = machine(
        &["diff", "dev:runner", "--last", "dev_data", "--explain"],
        0,
    );
    assert_eq!(diff["result"]["changes"].as_array().unwrap().len(), 2);
    assert!(diff["result"]["plan"].is_string());
    let rows = machine(&["rows", "dev:runner", "dev_data"], 0);
    assert_eq!(rows["result"]["rows"][0]["value"], "200");
    machine(&["rows", "dev:runner", "no_such_collection"], 1);
    let export = machine(
        &[
            "export",
            "dev:runner",
            "dev_data",
            "--format",
            "jsonl",
            "--out",
            "dump",
        ],
        0,
    );
    let manifest: serde_json::Value =
        serde_json::from_slice(&std::fs::read(fixture.law.path("dump/manifest.json")).unwrap())
            .unwrap();
    assert_eq!(export["result"], manifest);
    dev.stop();

    // 2. Out-of-window boundary: with a small pinned timeline budget, drive enough commits to
    //    evict version 1, then request `--from version:1 --to latest`. It must refuse with no
    //    partial diff and name the oldest pinned version.
    let mut dev_small = fixture.dev(
        "diff-window",
        &["--fresh", "--set", "host.dev.desk.timeline_bytes=2048"],
    );
    dev_small.wait_for(PUBLIC);
    let address2 = dev_public_address(&dev_small);
    for k in 1u64..=12u64 {
        let ks = k.to_string();
        let vs = (k * 10).to_string();
        dev_call_entry(
            &fixture,
            &address2,
            "runner/dev_fixture_put_row",
            &["--k", &ks, "--v", &vs],
        );
    }
    let evicted = Command::new(&fixture.compiler)
        .args([
            "store",
            "diff",
            "dev:runner",
            "--from",
            "version:1",
            "--to",
            "latest",
            "dev_data",
        ])
        .current_dir(fixture.law.dir.path())
        .env("XDG_RUNTIME_DIR", fixture.law.path("run"))
        .output()
        .unwrap();
    assert!(
        !evicted.status.success(),
        "out-of-window diff unexpectedly succeeded: {}",
        String::from_utf8_lossy(&evicted.stdout)
    );
    assert!(
        evicted.stdout.is_empty(),
        "out-of-window diff printed a partial diff: {}",
        String::from_utf8_lossy(&evicted.stdout)
    );
    let stderr = String::from_utf8_lossy(&evicted.stderr);
    assert!(
        stderr.contains("BelowFloor") && stderr.contains("oldest pinned version is "),
        "expected refusal naming oldest pinned version, got: {stderr}"
    );
    dev_small.stop();
}
