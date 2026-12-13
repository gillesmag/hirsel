use super::*;
use std::process::Output;

fn control(fixture: &Fixture, args: &[&str], machine: bool) -> Output {
    let mut command = Command::new(&fixture.compiler);
    command.args(args).arg("runner");
    if machine {
        command.arg("--json");
    }
    command
        .current_dir(fixture.law.dir.path())
        .env("XDG_RUNTIME_DIR", fixture.law.path("run"))
        .output()
        .unwrap()
}

fn machine(fixture: &Fixture, args: &[&str]) -> (Option<i32>, Value) {
    let answer = control(fixture, args, true);
    let json = serde_json::from_slice(&answer.stdout).unwrap_or_else(|e| panic!("{e}: {answer:?}"));
    (answer.status.code(), json)
}

fn assert_receipt(fixture: &Fixture, cause: &str, detail: &str) -> Value {
    let status_args = ["status", "--context", "dev", "--ready"];
    let (exit, wait) = machine(fixture, &["dev", "wait"]);
    assert_eq!(exit, Some(1), "{wait}");
    let (exit, status) = machine(fixture, &status_args);
    assert_eq!(exit, Some(0), "{status}");
    for field in ["attempted", "state", "active", "superseded", "cause", "log"] {
        assert_eq!(status["result"][field], wait["result"][field]);
    }
    assert_eq!(wait["result"]["cause"]["kind"], cause, "{wait}");
    assert!(
        wait["result"]["attempted"]["generation"].is_string(),
        "{wait}"
    );
    assert_eq!(wait["result"]["log"], "hirsel dev stderr");
    for (args, exit) in [(status_args.as_slice(), 0), (&["dev", "wait"][..], 1)] {
        let output = control(fixture, args, false);
        assert_eq!(output.status.code(), Some(exit), "{output:?}");
        let text = String::from_utf8(output.stdout).unwrap();
        assert!(text.contains(cause) && text.contains(detail), "{text}");
        assert!(
            text.contains("hirsel dev stderr") && text.contains("generation"),
            "{text}"
        );
    }
    wait
}

pub(super) fn assert_install_refusal(fixture: &Fixture, active: &Value) {
    let receipt = assert_receipt(fixture, "InstallRefused", "Migration");
    assert_eq!(receipt["result"]["cause"]["reason"], "Migration");
    assert_eq!(
        receipt["result"]["active"]["generation"],
        active["number"].as_u64().unwrap().to_string()
    );
    assert_ne!(
        receipt["result"]["attempted"]["generation"],
        receipt["result"]["active"]["generation"]
    );
}

pub(super) fn check_failed_edit() {
    let fixture = Fixture::new();
    let target_dir = fixture.law.path("runner/inputs");
    fs::create_dir(&target_dir).unwrap();
    let target = target_dir.join("current.hirsel");
    let source = fixture.law.path("runner/dev_place.hirsel");
    fs::rename(&source, &target).unwrap();
    symlink("inputs/current.hirsel", &source).unwrap();
    let mut dev = fixture.dev(
        "dev-edit-receipts",
        &["--json", "--set", "host.dev.rescan=3600000"],
    );
    dev.wait_for("\"Activated\"");
    let cli = |args: &[&str]| machine(&fixture, args);
    let (code, ready) = cli(&["status", "--context", "dev", "--ready"]);
    assert_eq!(code, Some(0), "{ready}");
    let active = &ready["result"]["active"];
    assert!(!active.is_null(), "{ready}");
    let serving = place_starter::serving_event(&dev);
    let address = serving["listen"].as_str().unwrap();
    diff_law::dev_call_entry(&fixture, address, "runner/dev_fixture_seed", &[]);
    let store = loopback_law::store_id(&fixture.store());
    let read = || diff_law::dev_call_entry(&fixture, address, "runner/dev_fixture_read", &[]);
    assert_eq!(read()["value"].as_u64(), Some(271828));
    let children = dev.children();
    let mut saved = tempfile::NamedTempFile::new_in(&target_dir).unwrap();
    saved.write_all(FIXTURE.as_bytes()).unwrap();
    saved.persist(&target).unwrap();
    let (code, unchanged) = cli(&["dev", "wait"]);
    assert_eq!(unchanged["result"]["state"], "Unchanged", "{unchanged}");
    assert_eq!(code, Some(0), "{unchanged}");
    assert_eq!(&unchanged["result"]["active"], active);
    assert!(unchanged["result"]["superseded"].is_null());
    assert_eq!(dev.children(), children);
    fixture
        .law
        .write("runner/dev_place.hirsel", "pub fn broken(");
    let (code, rejected) = cli(&["dev", "wait"]);
    assert_eq!(code, Some(1), "{rejected}");
    assert_eq!(rejected["result"]["state"], "Failed");
    assert!(!rejected["result"]["attempted"]["edit"].is_null());
    assert_eq!(&rejected["result"]["active"], active);
    assert!(rejected["result"]["superseded"].is_null());
    let checked = assert_receipt(&fixture, "CompilerDiagnostic", "message");
    assert_eq!(
        checked["result"]["attempted"],
        rejected["result"]["attempted"]
    );
    assert_eq!(cli(&["status", "--context", "dev", "--ready"]).0, Some(0));
    assert_eq!(read()["value"].as_u64(), Some(271828));
    assert_eq!(loopback_law::store_id(&fixture.store()), store);
    assert_eq!(place_starter::serving_event(&dev), serving);
    let private = format!("DEV_SYNTHETIC_{}", "PRIVATE".repeat(300));
    fixture.law.write(
        "runner/dev_place.hirsel",
        FIXTURE.replace("value + DEV_FIXTURE_RELEASE", &private),
    );
    let (code, redacted) = cli(&["dev", "wait"]);
    assert_eq!(code, Some(1), "{redacted}");
    let cause = &redacted["result"]["cause"];
    assert_eq!(cause["kind"], "CompilerDiagnostic", "{redacted}");
    assert!(cause.to_string().len() < 512 && !redacted.to_string().contains("DEV_SYNTHETIC"));
    assert_ne!(
        redacted["result"]["attempted"]["edit"],
        rejected["result"]["attempted"]["edit"]
    );
    fixture.law.write(
        "runner/dev_place.hirsel",
        FIXTURE.replace("value + DEV_FIXTURE_RELEASE", "value + 2u64"),
    );
    let (code, repaired) = cli(&["dev", "wait"]);
    assert_eq!(code, Some(0), "{repaired}");
    assert_eq!(repaired["result"]["state"], "Activated", "{repaired}");
    assert_eq!(&repaired["result"]["superseded"], active);
    assert!(repaired["result"]["cause"].is_null());
    let updated = place_starter::serving_event(&dev);
    assert_eq!(updated["pid"], serving["pid"], "{}", dev.log());
    assert_ne!(updated["generation"], serving["generation"]);
    assert_eq!(read()["value"].as_u64(), Some(271830));
    assert_eq!(loopback_law::store_id(&fixture.store()), store);
    assert_eq!(cli(&["dev", "stop"]).0, Some(0));
    assert!(dev.status().success(), "{}", dev.log());
    let output = fs::read_to_string(&dev.output).unwrap();
    let records = output
        .lines()
        .map(|l| serde_json::from_str::<serde_json::Value>(l).unwrap())
        .collect::<Vec<_>>();
    assert_eq!(records.first().unwrap()["kind"], "snapshot");
    for record in &records {
        hirsel_envelope::schema::validate_stream_record(record).unwrap();
    }
    assert!(
        records
            .iter()
            .any(|r| r["kind"] == "refusal" && r["payload"]["code"] == "build_refused")
    );
    assert_eq!(records.last().unwrap()["kind"], "end");
    assert_eq!(records.iter().filter(|r| r["kind"] == "end").count(), 1);
    let receipt = &records
        .iter()
        .find(|r| r["kind"] == "event" && r["payload"]["state"] == "Unchanged")
        .expect("unchanged edit's terminal event")["payload"];
    for field in ["attempted", "active", "superseded", "state"] {
        assert_eq!(receipt[field], unchanged["result"][field]);
    }
    for rejected in [rejected, redacted] {
        let expected = &rejected["result"];
        let retained = &records
            .iter()
            .find(|r| {
                r["payload"]["attempted"] == expected["attempted"]
                    && r["payload"]["state"] == "Failed"
            })
            .expect("selected edit's terminal event")["payload"];
        assert_eq!(retained["cause"], expected["cause"]);
    }
}
