use crate::provider_tests::Fixture;
use hirsel_core_ids::host_op::REMOVE_TREE;
use hirsel_rt_kernel::provider::IoError;
use std::os::unix::process::CommandExt;

const WIDE: usize = 1000;
const FILES: libc::rlim_t = 256;

/// `remove_tree` holds descriptors for the directories on its path, not for
/// their siblings: a tree of `WIDE` flat subdirectories goes away under a
/// descriptor limit of `FILES`, far below one per subdirectory.
#[test]
fn remove_tree_of_wide_directory_fits_a_small_descriptor_limit() {
    let mut command = hirsel_test_platform::process::command();
    command.args([
        "--ignored",
        "--exact",
        "remove_tree_tests::wide_tree_child",
        "--nocapture",
        "--test-threads=1",
    ]);
    // SAFETY: setrlimit is async-signal-safe and limits only this child.
    unsafe {
        command.pre_exec(|| {
            let limit = libc::rlimit {
                rlim_cur: FILES,
                rlim_max: FILES,
            };
            if libc::setrlimit(libc::RLIMIT_NOFILE, &limit) != 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let output = command.output().unwrap();
    assert!(
        output.status.success(),
        "{}\n{}\n{}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
#[ignore = "runs under a descriptor limit, invoked by its parent"]
fn wide_tree_child() {
    let mut f = Fixture::new();
    let wide = f.root.path().join("wide");
    for i in 0..WIDE {
        std::fs::create_dir_all(wide.join(format!("d{i}/inner"))).unwrap();
    }
    assert_eq!(f.simple(REMOVE_TREE, f.dir, b"wide", 0).error, IoError::OK);
    assert!(!wide.exists());
}
