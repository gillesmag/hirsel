use hirsel_core_driver::test_fixtures::native_options;
use hirsel_core_driver::{Backend, Link};
use hirsel_driver_fixtures::{
    PACKAGE_MAIN, PACKAGE_W, PACKAGE_X, PACKAGE_X_SOURCE, PACKAGE_Y, PACKAGE_Y_SOURCE,
    http_reply_bytes, package_bundle, package_entry,
};
use hirsel_native_fixtures::PackageLaw;
use hirsel_native_fixtures::process::{start_resident, start_resident_serving, stop_resident};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    process::Command,
    time::{Duration, Instant},
};
pub(crate) mod process {
    use hirsel_native_fixtures::process::CHILD_MARK;
    /// The child: run the request in `REQUEST_CHILD_ARGS` as `hirsel` does.
    #[test]
    #[ignore = "explicit native integration target"]
    fn request_child() {
        let Some(args) = std::env::var_os("REQUEST_CHILD_ARGS") else {
            return;
        };
        hirsel_test_platform::resolver::configure();
        let args: Vec<String> = serde_json::from_str(args.to_str().unwrap()).unwrap();
        use std::io::Write;
        std::io::stdout().write_all(CHILD_MARK.as_bytes()).unwrap();
        std::io::stdout().flush().unwrap();
        std::io::stderr().write_all(CHILD_MARK.as_bytes()).unwrap();
        if std::env::var_os("REQUEST_CHILD_NO_STDIN").is_some() {
            // SAFETY: this isolated request owns its inherited stdin descriptor.
            unsafe { libc::close(libc::STDIN_FILENO) };
        }
        crate::request::main(hirsel_compiler_id::IDENTITY, args)
    }
}
mod dev_laws;
include!("../test_resident_native.rs");
include!("../test_run_namespace_native.rs");
include!("../test_run_deploy_native.rs");
include!("../resident_grants_native.rs");
include!("../recording_desk_native.rs");
include!("../recording_exec_native.rs");
mod package_add_laws {
    include!("../package_add/laws.rs");
    include!("../package_add/laws_selection.rs");
    include!("../package_add/laws_update_audit.rs");
    include!("../package_add/laws_remove.rs");
    include!("../package_add/laws_workspace.rs");
    include!("../package_add/laws_git.rs");
    include!("../package_add/laws_git_fetch.rs");
    include!("../package_add/laws_git_bounds.rs");
    include!("../package_add/laws_git_add.rs");
    include!("../package_add/laws_git_locked.rs");
    include!("../package_add/laws_pins.rs");
}

use hirsel_driver_fixtures::recording::rl8_root_frames;
fn env_record_runtime() -> PathBuf {
    hirsel_driver_fixtures::record_runtime(&Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."))
}

/// A resident peak in KiB: `ru_maxrss` is KiB on Linux and bytes on macOS.
fn peak_kib(usage: &libc::rusage) -> i64 {
    match hirsel_core_driver::host::HOST_TARGET.os() {
        hirsel_core_layout::Os::Linux => usage.ru_maxrss,
        hirsel_core_layout::Os::Macos | hirsel_core_layout::Os::Ios => usage.ru_maxrss >> 10,
    }
}

fn wait_peak(child: std::process::Child) -> (Option<i32>, i64) {
    let pid = child.id() as libc::pid_t;
    let mut status = 0;
    let mut usage = std::mem::MaybeUninit::<libc::rusage>::uninit();
    loop {
        // SAFETY: this test owns the unreaped child; wait4 fills status and rusage.
        let waited = unsafe { libc::wait4(pid, &mut status, 0, usage.as_mut_ptr()) };
        if waited == pid {
            break;
        }
        assert_eq!(
            std::io::Error::last_os_error().kind(),
            std::io::ErrorKind::Interrupted
        );
    }
    let code = libc::WIFEXITED(status).then(|| libc::WEXITSTATUS(status));
    // SAFETY: wait4 succeeded.
    (code, peak_kib(&unsafe { usage.assume_init() }))
}

fn peak_rss(mut command: Command) -> (Option<i32>, String, i64) {
    let mut child = command
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let stderr = std::io::read_to_string(child.stderr.take().unwrap()).unwrap();
    let (status, peak) = wait_peak(child);
    (status, stderr, peak)
}
