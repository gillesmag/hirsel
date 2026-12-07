use std::{ffi::OsString, path::PathBuf, process::Command};

pub const HOST_TARGET: hirsel_core_layout::Target = hirsel_core_layout::Target::Aarch64Darwin;

pub fn link_sdk(target: hirsel_core_layout::Target) -> Option<OsString> {
    use hirsel_core_layout::Target;
    let sdk = match target {
        Target::Aarch64Darwin => "macosx",
        Target::Aarch64Ios => "iphoneos",
        Target::Aarch64IosSim => "iphonesimulator",
        Target::Aarch64Linux | Target::X86_64Linux => return None,
    };
    #[expect(
        clippy::disallowed_methods,
        reason = "a fixed system tool that reports the SDK path, run in the caller's session"
    )]
    let output = Command::new("/usr/bin/xcrun")
        .args(["--sdk", sdk, "--show-sdk-path"])
        .output()
        .ok()?;
    let path = PathBuf::from(std::str::from_utf8(&output.stdout).ok()?.trim());
    (output.status.success() && path.is_absolute() && path.is_dir()).then(|| path.into_os_string())
}

/// Process `pid`'s resident set in bytes (`proc_pid_rusage`'s `ri_resident_size`).
pub fn process_resident_bytes(pid: u32) -> Option<u64> {
    let mut usage = std::mem::MaybeUninit::<libc::rusage_info_v4>::uninit();
    // SAFETY: RUSAGE_INFO_V4 writes one rusage_info_v4 into the buffer.
    let rc = unsafe {
        libc::proc_pid_rusage(
            pid as libc::c_int,
            libc::RUSAGE_INFO_V4,
            usage.as_mut_ptr().cast(),
        )
    };
    // SAFETY: the call succeeded, so the whole struct is written.
    (rc == 0).then(|| unsafe { usage.assume_init() }.ri_resident_size)
}

/// Count of open file descriptors held by process `pid` (`PROC_PIDLISTFDS`).
pub fn process_fd_count(pid: u32) -> Option<usize> {
    let size = size_of::<libc::proc_fdinfo>() as libc::c_int;
    // SAFETY: passing a null buffer queries the required byte size without writing.
    let bytes = unsafe {
        libc::proc_pidinfo(
            pid as libc::c_int,
            libc::PROC_PIDLISTFDS,
            0,
            std::ptr::null_mut(),
            0,
        )
    };
    (bytes >= 0 && size > 0).then(|| (bytes / size) as usize)
}

#[cfg(any(test, feature = "native-test-fixtures"))]
use std::{io, path::Path};

/// A Mac runs and verifies the arm64 Darwin images a test links.
#[cfg(any(test, feature = "native-test-fixtures"))]
pub(crate) const RUNS_DARWIN_IMAGES: bool = true;

/// Process `pid`'s open descriptors, each as `<n> <kind>`, sorted; a socket
/// reads `socket:`, as Linux names it.
#[cfg(any(test, feature = "native-test-fixtures"))]
pub fn child_descriptors(pid: u32) -> Vec<String> {
    let size = size_of::<libc::proc_fdinfo>() as libc::c_int;
    let mut fds = vec![
        libc::proc_fdinfo {
            proc_fd: 0,
            proc_fdtype: 0
        };
        4096
    ];
    // SAFETY: the buffer is live and writable for its whole length.
    let got = unsafe {
        libc::proc_pidinfo(
            pid as libc::c_int,
            libc::PROC_PIDLISTFDS,
            0,
            fds.as_mut_ptr().cast(),
            size * fds.len() as libc::c_int,
        )
    };
    assert!(got >= 0, "{}", io::Error::last_os_error());
    fds.truncate((got / size) as usize);
    let mut open: Vec<String> = fds
        .iter()
        .map(|fd| match fd.proc_fdtype as libc::c_int {
            libc::PROX_FDTYPE_SOCKET => format!("{} socket:", fd.proc_fd),
            kind => format!("{} kind:{kind}", fd.proc_fd),
        })
        .collect();
    open.sort();
    open
}

#[cfg(any(test, feature = "native-test-fixtures"))]
pub fn child_maps(_pid: u32) -> String {
    panic!("Linux mapping fixtures require procfs")
}

/// `hirsel prof attach` refuses on macOS (it needs `task_for_pid`), so a
/// Darwin test that needs a child's code range has no capture to compare.
#[cfg(any(test, feature = "native-test-fixtures"))]
pub fn child_code_range(_pid: u32, _image: &Path) -> std::ops::Range<u64> {
    panic!("hirsel prof attach refuses on macOS; no attach capture to compare")
}

/// Reading another process's memory on macOS needs `task_for_pid`, which a
/// test process is not entitled to.
#[cfg(any(test, feature = "native-test-fixtures"))]
pub fn child_memory_hits(_pid: u32, _needle: &[u8]) -> Option<usize> {
    None
}
