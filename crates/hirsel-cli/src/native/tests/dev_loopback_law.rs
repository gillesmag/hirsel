use super::place_starter;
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
