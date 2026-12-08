use super::{
    Fixture, PUBLIC,
    diff_law::{dev_call_entry, dev_public_address, write_dev_diff_fixture},
    place_starter,
};
use std::{fs, process::Command};

#[test]
fn package_dev_refuses_recording_before_creating_state() {
    let package = tempfile::tempdir().unwrap();
    fs::write(
        package.path().join("main.hirsel"),
        "pub fn main() -> () {}\n",
    )
    .unwrap();
    let result = Command::new(place_starter::input("HIRSEL_DEV_TEST_DRIVER"))
        .arg("dev")
        .arg(package.path())
        .args(["--record", "--settings"])
        .arg(package.path().join("missing.hcfg"))
        .output()
        .unwrap();
    assert_eq!(result.status.code(), Some(2), "{result:?}");
    let log = String::from_utf8_lossy(&result.stderr);
    assert!(
        log.contains("hirsel dev does not support --record"),
        "{log}"
    );
    assert!(!package.path().join(".hirsel-dev").exists());
}

fn head(state: &std::path::Path, prior: Option<&std::path::Path>) -> super::StoreId {
    use hirsel_cli_launcher::operator::{Answer, Ask, connect};
    let mut operator = connect(state).unwrap();
    operator
        .set_read_timeout(Some(std::time::Duration::from_secs(5)))
        .unwrap();
    operator.send(&Ask::Node).unwrap();
    let Some(Answer::Node(node)) = operator.recv().unwrap() else {
        panic!("the package Catalog gave no node view");
    };
    assert_eq!(node.enrolled, Some(1));
    assert!(node.journal_ready);
    let assignment = node
        .assignments
        .iter()
        .find(|row| row.group == "dev")
        .unwrap();
    let bucket = node.seed.unwrap().bucket;
    let key = format!("{}place/{}/head", bucket.prefix, assignment.place);
    let result = Command::new("python3")
        .args(["-c", include_str!("../../testdata/dev_loopback_head.py")])
        .arg(state)
        .args([&bucket.endpoint, &bucket.name, &bucket.aws_region, &key])
        .args(prior)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    serde_json::from_slice(&result.stdout).unwrap()
}

pub(super) fn store_id(store: &std::path::Path) -> super::StoreId {
    head(&store.join("fleet"), None)
}

fn rows(fixture: &Fixture) -> String {
    let result = Command::new(&fixture.compiler)
        .args(["store", "rows", "dev:runner", "dev_data"])
        .current_dir(fixture.law.dir.path())
        .env("XDG_RUNTIME_DIR", fixture.law.path("run"))
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
    String::from_utf8(result.stdout).unwrap()
}

#[test]
fn package_dev_loopback_serves_a_streamed_store() {
    let fixture = Fixture::new();
    let prior = fixture.law.path("prior-head.json");
    write_dev_diff_fixture(&fixture);
    let mut dev = fixture.dev("streamed", &[]);
    dev.wait_for(PUBLIC);
    let address = dev_public_address(&dev);
    dev_call_entry(
        &fixture,
        &address,
        "runner/dev_fixture_put_row",
        &["--k", "17", "--v", "9455"],
    );
    let source = fixture.law.path("runner/dev_place.hirsel");
    let old = fs::read_to_string(&source).unwrap();
    let edit = old.replace(
        "DEV_FIXTURE_RELEASE: u64 = 0u64",
        "DEV_FIXTURE_RELEASE: u64 = 2u64",
    );
    assert_ne!(edit, old);
    fs::write(&source, edit).unwrap();
    dev.wait_for("hirsel dev: serving generation 2,");
    assert!(rows(&fixture).contains("9455"));
    head(&fixture.store().join("fleet"), Some(&prior));
    let log = dev.stop();
    assert!(log.contains("(objects@1)"), "{log}");
    assert!(!fixture.store().join("LOCK").exists());

    let mut restarted = fixture.dev("streamed-restart", &[]);
    restarted.wait_for(PUBLIC);
    let recovered = rows(&fixture);
    assert!(recovered.contains("9455"), "{recovered}");
    head(&fixture.store().join("fleet"), Some(&prior));
    let log = restarted.stop();
    assert!(log.contains("(objects@1)"), "{log}");

    let active = fixture.state()[2]["active"]["identity"].clone();
    let edit = fs::read_to_string(&source).unwrap().replace(
        "DEV_FIXTURE_RELEASE: u64 = 2u64",
        "DEV_FIXTURE_RELEASE: u64 = 4u64",
    );
    fs::write(&source, edit).unwrap();
    let mut installed = fixture.dev(
        "predecessor-install",
        &[
            "--grant",
            "Net=Listen 127.0.0.1/32 0-65535;UdpBind 127.0.0.1/32 32000-32000",
        ],
    );
    installed.wait_for("installed activation");
    installed.wait_for(PUBLIC);
    assert_ne!(fixture.state()[2]["active"]["identity"], active);
    assert!(rows(&fixture).contains("9455"));
    head(&fixture.store().join("fleet"), Some(&prior));
    assert!(installed.stop().contains("(objects@1)"));

    let mut fresh = fixture.dev("fresh", &["--fresh"]);
    fresh.wait_for(PUBLIC);
    let fresh_rows = rows(&fixture);
    assert!(!fresh_rows.contains("9455"), "{fresh_rows}");
    assert!(fresh.stop().contains("(objects@1)"));
}

#[test]
fn package_dev_refuses_an_existing_directory_store() {
    let package = tempfile::tempdir().unwrap();
    fs::write(
        package.path().join("main.hirsel"),
        "pub fn main() -> () {}\n",
    )
    .unwrap();
    let store = tempfile::tempdir().unwrap();
    let lock = store.path().join("LOCK");
    fs::write(&lock, b"pre-cutover").unwrap();
    let result = Command::new(place_starter::input("HIRSEL_DEV_TEST_DRIVER"))
        .arg("dev")
        .arg(package.path())
        .arg("--store")
        .arg(store.path())
        .output()
        .unwrap();
    assert_eq!(result.status.code(), Some(2), "{result:?}");
    let log = String::from_utf8_lossy(&result.stderr);
    assert!(
        log.contains("a Directory dev Store cannot open on local_bucket"),
        "{log}"
    );
    assert_eq!(fs::read(lock).unwrap(), b"pre-cutover");
    assert!(!store.path().join("fleet").exists());
}

#[test]
fn package_dev_loopback_refuses_nonzero_objects_cache() {
    let package = tempfile::tempdir().unwrap();
    fs::write(
        package.path().join("main.hirsel"),
        "pub fn main() -> () {}\n",
    )
    .unwrap();
    let compiler = place_starter::input("HIRSEL_DEV_TEST_DRIVER");
    for key in ["host.objects_cache_bytes", "host.warmup_budget_bytes"] {
        let result = Command::new(&compiler)
            .arg("dev")
            .arg(package.path())
            .args(["--set", &format!("{key}=1")])
            .output()
            .unwrap();
        assert_eq!(result.status.code(), Some(2), "{result:?}");
        let log = String::from_utf8_lossy(&result.stderr);
        assert!(log.contains("objects-cache=0 invariant violated"), "{log}");
        assert!(!package.path().join(".hirsel-dev").exists());
    }
}
