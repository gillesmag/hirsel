use super::{
    Fixture, PUBLIC,
    diff_law::{dev_call_entry, dev_public_address, write_dev_diff_fixture},
};
use serde_json::Value;
use std::process::Command;

fn run_eval_json(fixture: &Fixture, args: &[&str]) -> (i32, Value) {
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
        panic!("invalid eval JSON (exit {code}): {e}\nstdout: {stdout}\nstderr: {stderr}")
    });
    (code, value)
}

#[test]
fn package_dev_warm_eval_reads_live_store_and_preserves_build_worker() {
    let fixture = Fixture::dedicated();
    write_dev_diff_fixture(&fixture);
    let mut dev = fixture.dev("warm-eval", &[]);
    dev.wait_for(PUBLIC);
    let address = dev_public_address(&dev);

    dev_call_entry(
        &fixture,
        &address,
        "runner/dev_fixture_put_row",
        &["--k", "1", "--v", "111"],
    );
    dev_call_entry(
        &fixture,
        &address,
        "runner/dev_fixture_put_row",
        &["--k", "2", "--v", "222"],
    );

    // 1. Warm pure expression through --dev-build-worker.
    let (code, expr) = run_eval_json(
        &fixture,
        &[
            "eval",
            "--dev",
            "--in-package",
            "runner",
            "--json",
            "1u64 + 2u64",
        ],
    );
    assert_eq!(code, 0, "{expr}");
    assert_eq!(expr["value"], "3");

    // 2. Live Store count via `desk.count_at` and generated `schema.dev_data()`.
    let (code, count) = run_eval_json(
        &fixture,
        &[
            "eval",
            "--dev",
            "--in-package",
            "runner",
            "--json",
            "desk.count_at(db, schema.dev_data(), Unbounded, Unbounded)",
        ],
    );
    assert_eq!(code, 0, "{count}");
    assert_eq!(count["value"], "Ok(2)");
    assert_eq!(
        count["receipt"]["warm"], true,
        "expected warm worker hit: {count}"
    );

    // 3. Uncatchable row-limit cap against live dev Store (Law E-L2).
    let (cap_code, capped) = run_eval_json(
        &fixture,
        &[
            "eval",
            "--dev",
            "--in-package",
            "runner",
            "--row-limit",
            "1",
            "--json",
            "match desk.scan_raw(db, \"dev_data\", 10u64) { Ok(rs) => list.len(rs), Error(_) => 999u64 }",
        ],
    );
    assert_eq!(cap_code, 3, "row-limit cap must exit 3: {capped}");
    assert!(
        capped["value"].is_null(),
        "capped eval must emit no value: {capped}"
    );
    assert_eq!(capped["receipt"]["cap"], "row-limit");

    dev.stop();
}
