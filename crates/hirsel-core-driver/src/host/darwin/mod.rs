use std::{ffi::OsString, path::PathBuf, process::Command};

pub(crate) const HOST_TARGET: hirsel_core_layout::Target =
    hirsel_core_layout::Target::Aarch64Darwin;

pub(crate) fn link_sdk(target: hirsel_core_layout::Target) -> Option<OsString> {
    use hirsel_core_layout::Target;
    let sdk = match target {
        Target::Aarch64Darwin => "macosx",
        Target::Aarch64Ios => "iphoneos",
        Target::Aarch64IosSim => "iphonesimulator",
        Target::Aarch64Linux | Target::X86_64Linux => return None,
    };
    let output = Command::new("/usr/bin/xcrun")
        .args(["--sdk", sdk, "--show-sdk-path"])
        .output()
        .ok()?;
    let path = PathBuf::from(std::str::from_utf8(&output.stdout).ok()?.trim());
    (output.status.success() && path.is_absolute() && path.is_dir()).then(|| path.into_os_string())
}

pub(crate) mod spawn;

#[cfg(test)]
use std::{io, os::fd::RawFd, path::Path};

/// A Mac runs and verifies the arm64 Darwin images a test links.
#[cfg(test)]
pub(crate) const RUNS_DARWIN_IMAGES: bool = true;

/// What a C driver links after the runtime archive for a program the launcher
/// laws build by hand: the frameworks besides libSystem that the runtime imports.
#[cfg(test)]
pub(crate) const RUNTIME_LIBRARIES: &[&str] =
    &["-framework", "Security", "-framework", "CoreFoundation"];

/// A shell fragment that appends `<n> <kind>:[<inode>]` to `$out` for each
/// open descriptor `$n` (launcher laws); a pipe is a FIFO here.
#[cfg(test)]
pub(crate) const FD_REPORT: &str = "[ -e /dev/fd/$n ] && stat -L -f '%HT %i' /dev/fd/$n | { read k i; k=$(echo \"$k\" | tr A-Z a-z); [ \"$k\" = fifo ] && k=pipe; echo \"$n $k:[$i]\" >> \"$out\"; }";

/// Process `pid` as the launcher laws watch it: `None` once it no longer exists,
/// `Some(true)` while it is a zombie its parent has not reaped, `Some(false)` while it runs.
#[cfg(test)]
pub(crate) fn zombie(pid: libc::pid_t) -> Option<bool> {
    // kill(pid, 0) finds a zombie too; proc_pidinfo gives its BSD status (SZOMB 5),
    // and refuses a zombie on some releases, which reads as a zombie here.
    const SZOMB: u32 = 5;
    let exists = unsafe { libc::kill(pid, 0) } == 0
        || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM);
    if !exists {
        return None;
    }
    // SAFETY: an all-zero proc_bsdinfo is a valid output record; proc_pidinfo fills it.
    let mut info: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
    let size = std::mem::size_of::<libc::proc_bsdinfo>() as libc::c_int;
    let read =
        unsafe { libc::proc_pidinfo(pid, libc::PROC_PIDTBSDINFO, 0, (&raw mut info).cast(), size) };
    Some(read != size || info.pbi_status == SZOMB)
}

/// `<kind>:[<inode>]` of this process's descriptor `fd`, as FD_REPORT writes it.
#[cfg(test)]
pub(crate) fn fd_report(fd: RawFd) -> String {
    // SAFETY: an all-zero stat is a valid output record; fstat writes one.
    let mut status: libc::stat = unsafe { std::mem::zeroed() };
    assert_eq!(unsafe { libc::fstat(fd, &mut status) }, 0);
    let kind = match status.st_mode & libc::S_IFMT {
        libc::S_IFSOCK => "socket",
        libc::S_IFIFO => "pipe",
        _ => "file",
    };
    format!("{kind}:[{}]", status.st_ino)
}

/// A shell fragment that exits 24 unless the shell running it leads its own
/// session (launcher laws): `ps` marks a session leader with `s`.
#[cfg(test)]
pub(crate) const SESSION_LEADER: &str = "case $(ps -o stat= -p $$) in *s*) ;; *) exit 24 ;; esac";

/// The paths this process holds open, one entry per descriptor that names one.
#[cfg(test)]
pub(crate) fn open_paths() -> Vec<PathBuf> {
    let fds: Vec<RawFd> = std::fs::read_dir("/dev/fd")
        .unwrap()
        .filter_map(|fd| fd.unwrap().file_name().to_str()?.parse().ok())
        .collect();
    fds.into_iter()
        // SAFETY: F_GETPATH only reads the descriptor; one closed since the
        // listing (the listing's own) fails with EBADF.
        .filter_map(|fd| {
            hirsel_host_tools::fd_path(&unsafe { std::os::fd::BorrowedFd::borrow_raw(fd) }).ok()
        })
        .collect()
}

/// Process `pid`'s open descriptors, each as `<n> <kind>`, sorted; a socket
/// reads `socket:`, as Linux names it.
#[cfg(test)]
pub(crate) fn child_descriptors(pid: u32) -> Vec<String> {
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

/// `hirsel prof attach` refuses on macOS (it needs `task_for_pid`), so a
/// Darwin test that needs a child's code range has no capture to compare.
#[cfg(test)]
pub(crate) fn child_code_range(_pid: u32, _image: &Path) -> std::ops::Range<u64> {
    panic!("hirsel prof attach refuses on macOS; no attach capture to compare")
}

/// Reading another process's memory on macOS needs `task_for_pid`, which a
/// test process is not entitled to.
#[cfg(test)]
pub(crate) fn child_memory_hits(_pid: u32, _needle: &[u8]) -> Option<usize> {
    None
}
