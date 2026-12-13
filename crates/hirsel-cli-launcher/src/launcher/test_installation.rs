use std::path::{Path, PathBuf};
use std::process::Command;

pub(in crate::launcher) fn path() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(std::env::var_os("HIRSEL_PLACE_TEST_INSTALL").expect("installed archives"))
        .canonicalize()
        .unwrap()
}

fn stage_tree(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for item in std::fs::read_dir(from).unwrap() {
        let item = item.unwrap();
        let src = std::fs::canonicalize(item.path()).unwrap();
        let dst = to.join(item.file_name());
        if src.is_dir() {
            stage_tree(&src, &dst);
        } else if std::fs::hard_link(&src, &dst).is_err() {
            std::fs::copy(&src, &dst).unwrap();
        }
    }
}

pub(in crate::launcher) fn in_installed_harness(test: &str) -> bool {
    const CHILD: &str = "HIRSEL_INSTALLED_LAW_CHILD";
    if std::env::var_os(CHILD).is_some_and(|name| name == test) {
        return true;
    }
    let scratch = std::env::var_os("XDG_CACHE_HOME")
        .and_then(|d| {
            let _ = std::fs::create_dir_all(&d);
            tempfile::tempdir_in(d).ok()
        })
        .unwrap_or_else(|| tempfile::tempdir().unwrap());
    let install = path();
    for item in std::fs::read_dir(install).unwrap() {
        let item = item.unwrap();
        let name = item.file_name();
        if name == "hirsel" {
            continue;
        }
        let src = std::fs::canonicalize(item.path()).unwrap();
        let dst = scratch.path().join(&name);
        if name == "core-packages" || name == "libexec" {
            std::os::unix::fs::symlink(&src, &dst).unwrap();
            continue;
        }
        if src.is_dir() {
            stage_tree(&src, &dst);
        } else if std::fs::hard_link(&src, &dst).is_err() {
            std::fs::copy(&src, &dst).unwrap();
        }
    }
    let exe = scratch.path().join("hirsel");
    std::fs::copy(std::env::current_exe().unwrap(), &exe).unwrap();
    let output = Command::new(exe)
        .args(["--exact", test, "--nocapture"])
        .env(CHILD, test)
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success() && stdout.contains("1 passed"),
        "{stdout}\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    false
}
