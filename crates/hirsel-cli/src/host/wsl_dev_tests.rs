#![cfg(target_os = "linux")]

use super::*;

#[test]
fn wsl_dev_refuses_state_and_explicit_store_before_writing() {
    let temp = tempfile::tempdir().unwrap();
    let windows = temp.path().join("Windows drive");
    let native = temp.path().join("native");
    fs::create_dir(&windows).unwrap();
    fs::create_dir(&native).unwrap();
    let store = windows.join("new").join("store");
    let error = |result: Result<Directory, Error>| result.err().unwrap().to_string();
    wsl_storage::with_test_mount(wsl_storage::test_windows_drive, || {
        let state_error = error(Directory::open(&windows, Some(&native), false, None));
        assert!(state_error.contains("dev state"));
        assert!(state_error.contains(&*windows.join(".hirsel-dev").to_string_lossy()));
        let store_error = error(Directory::open(&native, Some(&store), false, None));
        assert!(store_error.contains("Store"));
        assert!(store_error.contains(&*store.to_string_lossy()));
        for refusal in [state_error, store_error] {
            assert!(refusal.contains("Windows-backed WSL mount (9p)"));
            assert!(refusal.contains("~/src"));
        }
    });
    assert!(fs::read_dir(windows).unwrap().next().is_none());
    assert!(fs::read_dir(native).unwrap().next().is_none());
}

#[test]
fn wsl_probe_preserves_native_store_overlap_refusal() {
    let temp = tempfile::tempdir().unwrap();
    let manifest = temp.path().join(hirsel_pkg::package_dir::MANIFEST);
    fs::write(&manifest, b"unchanged").unwrap();
    let refusal = Directory::open(temp.path(), Some(&manifest), false, None)
        .err()
        .unwrap();
    assert!(refusal.to_string().contains("overlaps"), "{refusal}");
    assert_eq!(fs::read(&manifest).unwrap(), b"unchanged");
}
