//! Reexecute native libtest children: directly on the host's own architecture,
//! and through the explicitly selected ARM runner for aarch64 Linux under QEMU.
use std::{
    ffi::OsStr,
    process::{Command, Output},
};

pub fn command() -> Command {
    command_for(std::env::current_exe().unwrap().as_os_str())
}

pub fn command_for(executable: &OsStr) -> Command {
    #[cfg(all(target_arch = "aarch64", target_os = "linux"))]
    {
        let runner = std::env::var_os("HIRSEL_QEMU_AARCH64")
            .expect("ARM runtime tests require an explicit HIRSEL_QEMU_AARCH64");
        let sysroot = std::env::var_os("HIRSEL_AARCH64_SYSROOT")
            .expect("ARM runtime tests require an explicit HIRSEL_AARCH64_SYSROOT");
        let mut command = Command::new(runner);
        command.arg("-L").arg(sysroot).arg(executable);
        command
    }
    #[cfg(not(all(target_arch = "aarch64", target_os = "linux")))]
    Command::new(executable)
}

/// Run one test in its own process. The parent returns true after the
/// child's test passes. The child returns false and runs the test body.
pub fn run_isolated(test: &str) -> bool {
    const CASE: &str = "HIRSEL_TEST_ISOLATED_CASE";
    if std::env::var_os(CASE).as_deref() == Some(OsStr::new(test)) {
        return false;
    }
    let mut child = command();
    child.env(CASE, test);
    run_exactly(child, test);
    true
}

/// Run `child`, a libtest binary, on `test` alone, and require that it ran
/// exactly that one test and it passed: a name that matches no test runs
/// nothing, and that is no pass.
pub fn run_exactly(mut child: Command, test: &str) {
    let output = child
        .args(["--exact", test, "--format=terse"])
        .output()
        .unwrap();
    assert_exact_pass(test, &output);
}

/// Require the exact-test verdict after a parent has finished driving a child.
pub fn assert_exact_pass(test: &str, output: &Output) {
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success() && stdout.contains("test result: ok. 1 passed;"),
        "{test}: {}\n{stdout}\n{}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
}

/// A resident peak in KiB: `ru_maxrss` is KiB on Linux and bytes on macOS.
pub fn peak_kib(usage: &libc::rusage) -> i64 {
    #[cfg(target_os = "linux")]
    return usage.ru_maxrss;
    #[cfg(target_vendor = "apple")]
    return usage.ru_maxrss >> 10;
}

pub fn wait_peak(child: std::process::Child) -> (Option<i32>, i64) {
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

pub fn peak_rss(mut command: Command) -> (Option<i32>, String, i64) {
    let mut child = command
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let stderr = std::io::read_to_string(child.stderr.take().unwrap()).unwrap();
    let (status, peak) = wait_peak(child);
    (status, stderr, peak)
}
