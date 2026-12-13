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

#[test]
fn package_dev_what_if_overlay_isolates_live_store_l_d7() {
    let fixture = Fixture::dedicated();
    write_dev_diff_fixture(&fixture);
    let mut dev = fixture.dev("what-if", &[]);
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

    let (refuse_code, refused) = run_eval_json(
        &fixture,
        &[
            "eval",
            "--dev",
            "--in-package",
            "runner",
            "--json",
            "let mut v: Bytes = list.new()\nlist.push(mut v, 9u8)\ndesk.put_u64(db, \"dev_data\", 3u64, v)",
        ],
    );
    assert_eq!(
        refuse_code, 2,
        "write without --what-if must exit 2: {refused}"
    );
    assert!(refused["value"].is_null(), "{refused}");

    let (wi_code, wi) = run_eval_json(
        &fixture,
        &[
            "eval",
            "--dev",
            "--what-if",
            "--in-package",
            "runner",
            "--json",
            "let mut v: Bytes = list.new()\nlist.push(mut v, 42u8)\nlet _ = desk.put_u64(db, \"dev_data\", 3u64, v)\nlet _ = desk.put_u64(db, \"dev_data\", 1u64, v)\nlet _ = desk.delete_u64(db, \"dev_data\", 2u64)\ndesk.count(db, \"dev_data\")",
        ],
    );
    assert_eq!(wi_code, 0, "{wi}");
    assert_eq!(wi["value"], "Ok(2)");
    let diff = wi["diff"].as_array().expect("diff array");
    assert_eq!(diff.len(), 3, "expected changed/removed/added diff: {wi}");
    assert!(diff.iter().any(|d| d["kind"] == "changed"));
    assert!(diff.iter().any(|d| d["kind"] == "removed"));
    assert!(diff.iter().any(|d| d["kind"] == "added"));

    let (live_code, live) = run_eval_json(
        &fixture,
        &[
            "eval",
            "--dev",
            "--in-package",
            "runner",
            "--json",
            "(desk.count(db, \"dev_data\"), desk.get_u64(db, \"dev_data\", 3u64), desk.get_u64(db, \"dev_data\", 2u64))",
        ],
    );
    assert_eq!(live_code, 0, "{live}");
    let val = live["value"].as_str().unwrap_or("");
    assert!(
        val.starts_with("(Ok(2), Ok(None), Ok(Some("),
        "live Store mutated by --what-if overlay! got: {live}"
    );

    dev.stop();
}

pub(super) fn dev_build_worker_or_zombie_children(parent_pid: u32) -> Vec<(u32, String)> {
    let output = Command::new("ps")
        .args(["-eo", "pid=,ppid=,stat=,args="])
        .output()
        .unwrap();
    assert!(output.status.success());
    let mut found = Vec::new();
    for line in String::from_utf8_lossy(&output.stdout).lines() {
        let mut parts = line.split_whitespace();
        let Some(pid) = parts.next().and_then(|s| s.parse::<u32>().ok()) else {
            continue;
        };
        let Some(ppid) = parts.next().and_then(|s| s.parse::<u32>().ok()) else {
            continue;
        };
        let Some(state) = parts.next() else {
            continue;
        };
        if ppid != parent_pid {
            continue;
        }
        let args: Vec<&str> = parts.collect();
        if state.starts_with('Z')
            || args
                .iter()
                .any(|&arg| arg == crate::request::launch::dev::compiler::WORKER)
        {
            found.push((pid, format!("{state}: {}", args.join(" "))));
        }
    }
    found
}

#[test]
fn package_dev_no_reload_terminates_build_worker_and_allows_lazy_eval() {
    let fixture = Fixture::dedicated();
    write_dev_diff_fixture(&fixture);
    let mut dev = fixture.dev("no-reload", &["--no-reload"]);
    dev.wait_for(PUBLIC);
    let address = dev_public_address(&dev);
    let dev_pid = dev.child.id();

    let lingering = dev_build_worker_or_zombie_children(dev_pid);
    assert!(
        lingering.is_empty(),
        "--no-reload left --dev-build-worker or zombie children alive: {lingering:?}"
    );

    dev_call_entry(
        &fixture,
        &address,
        "runner/dev_fixture_put_row",
        &["--k", "1", "--v", "111"],
    );

    fixture.release(1);
    std::thread::sleep(std::time::Duration::from_millis(400));
    let after_edit = dev_build_worker_or_zombie_children(dev_pid);
    assert!(
        after_edit.is_empty(),
        "--no-reload must not respawn --dev-build-worker after a source edit: {after_edit:?}"
    );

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

    dev.stop();
}
