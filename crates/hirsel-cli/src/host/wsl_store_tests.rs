#![cfg(target_os = "linux")]

use super::*;
use hirsel_cli_args::{Action, parse};

#[test]
fn wsl_store_backup_refuses_alias_parent_and_probe_error_before_writing() {
    let root = tempfile::tempdir().unwrap();
    let windows = root.path().join("Windows drive");
    let alias = root.path().join("alias");
    let source = root.path().join("source");
    fs::create_dir(&source).unwrap();
    fs::create_dir(&windows).unwrap();
    std::os::unix::fs::symlink(&windows, &alias).unwrap();
    let target = alias.join("backup");
    let Action::Invoke(hirsel_cli_args::Invocation::Store(offline)) = parse([
        "store".into(),
        "backup".into(),
        source.to_str().unwrap().into(),
        target.to_str().unwrap().into(),
        "--custody".into(),
        root.path().to_str().unwrap().into(),
    ])
    .unwrap() else {
        panic!("expected Store backup");
    };
    wsl_storage::with_test_mount(wsl_storage::test_windows_drive, || {
        for refusal in [
            run(offline).unwrap_err(),
            online_backup(root.path(), "place", &target, root.path()).unwrap_err(),
        ] {
            let detail = refusal.to_string();
            assert!(detail.contains(&*target.to_string_lossy()), "{detail}");
            assert!(detail.contains("~/src"), "{detail}");
        }
    });
    wsl_storage::with_test_mount(
        |_| Err(io::Error::from_raw_os_error(libc::EIO)),
        || {
            let error = online_backup(root.path(), "place", &target, root.path()).unwrap_err();
            assert_eq!(
                error.downcast_ref::<io::Error>().unwrap().raw_os_error(),
                Some(libc::EIO)
            );
        },
    );
    assert!(fs::read_dir(&windows).unwrap().next().is_none());

    wsl_storage::with_test_mount(
        |dir| {
            let path = fs::read_link(hirsel_host_tools::fd_path(dir)?)?;
            if path.ends_with("backup") {
                Err(io::Error::from_raw_os_error(libc::EIO))
            } else {
                Ok(None)
            }
        },
        || {
            let error = online_backup(root.path(), "place", &target, root.path()).unwrap_err();
            assert_eq!(
                error.downcast_ref::<io::Error>().unwrap().raw_os_error(),
                Some(libc::EIO)
            );
        },
    );
    assert!(fs::read_dir(target).unwrap().next().is_none());
}
