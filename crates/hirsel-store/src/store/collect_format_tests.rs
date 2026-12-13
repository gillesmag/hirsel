use super::super::{capacity, gc};
use crate::Store;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

const CHILD_ROOT: &str = "HIRSEL_STORE_TEST_CAPACITY_ROOT";

fn product(root: &Path, n: u8, bytes: usize) -> PathBuf {
    let path = root.join("products").join(format!("{n:02x}").repeat(32));
    fs::create_dir_all(&path).unwrap();
    fs::write(path.join("product"), vec![n; bytes]).unwrap();
    path
}

#[test]
fn an_opener_obeys_the_capacity_the_store_root_records_not_its_own_config() {
    const RECORDED: u64 = 4 << 20;
    const CONFIGURED: u64 = 64 << 10;
    if let Some(root) = std::env::var_os(CHILD_ROOT).map(PathBuf::from) {
        let store = Store::cas(&root).unwrap();
        let trigger = product(&root, 0xff, 8 << 10);
        super::super::commit_entry(&trigger).unwrap();
        store.put(&vec![9u8; 32 << 10]).unwrap();
        store.commit().unwrap();
        let fresh = root.with_file_name("fresh");
        drop(Store::cas(&fresh).unwrap());
        assert_eq!(capacity(&fresh).unwrap(), CONFIGURED);
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("store");
    Store::cas(&root).unwrap().set_capacity(RECORDED).unwrap();
    let products: Vec<_> = (1..=6).map(|n| product(&root, n, 40 << 10)).collect();
    let config = dir.path().join("config");
    fs::create_dir_all(config.join("hirsel")).unwrap();
    fs::write(
        config.join("hirsel/config.hcfg"),
        format!("user_v1.Config(routes: [], store_capacity_bytes: Some({CONFIGURED}))"),
    )
    .unwrap();
    let module = module_path!().split_once("::").unwrap().1;
    let test =
        format!("{module}::an_opener_obeys_the_capacity_the_store_root_records_not_its_own_config");
    let output = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", &test])
        .env(CHILD_ROOT, &root)
        .env("XDG_CONFIG_HOME", &config)
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success() && stdout.contains("1 passed"),
        "child failed: {stdout}\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(capacity(&root).unwrap(), RECORDED);
    for path in &products {
        assert!(
            path.exists(),
            "{} trimmed under the recorded capacity",
            path.display()
        );
    }
}

#[test]
fn an_older_store_format_is_rebuilt_and_a_newer_one_refused() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("store");
    let old = product(&root, 1, 4 << 10);
    fs::create_dir_all(root.join("packs/g0")).unwrap();
    fs::create_dir_all(root.join("v1/entries")).unwrap();
    fs::write(root.join("v1/entries/kept"), b"bootstrap tool").unwrap();
    fs::write(root.join("FORMAT"), b"hirsel store 1\n").unwrap();
    drop(Store::cas(&root).unwrap());
    assert!(!old.exists() && !root.join("packs/g0").exists());
    assert_eq!(
        fs::read(root.join("v1/entries/kept")).unwrap(),
        b"bootstrap tool"
    );
    let format = fs::read(root.join("FORMAT")).unwrap();
    assert_eq!(
        format,
        format!("hirsel store 2\ncapacity {}\n", capacity(&root).unwrap()).as_bytes()
    );

    let newer = dir.path().join("newer");
    let kept = product(&newer, 2, 4 << 10);
    fs::write(newer.join("FORMAT"), b"hirsel store 3\ncapacity 1\n").unwrap();
    drop(Store::cas(&newer).unwrap());
    assert!(gc(&newer, 0, 0).is_err());
    assert!(kept.exists());
    assert_eq!(
        fs::read(newer.join("FORMAT")).unwrap(),
        b"hirsel store 3\ncapacity 1\n"
    );
}
