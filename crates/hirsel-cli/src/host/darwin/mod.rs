use std::io;
use std::os::fd::RawFd;
mod lsp_test;
pub(crate) use lsp_test::offline_editor;
/// What a C driver links after the runtime archive for a program the launcher
/// laws build by hand: the frameworks besides libSystem that the runtime imports.
pub(crate) const RUNTIME_LIBRARIES: &[&str] =
    &["-framework", "Security", "-framework", "CoreFoundation"];

/// A shell fragment that appends `<n> <kind>:[<inode>]` to `$out` for each
/// open descriptor `$n` (launcher laws); a pipe is a FIFO here.
pub(crate) const FD_REPORT: &str = "[ -e /dev/fd/$n ] && stat -L -f '%HT %i' /dev/fd/$n | { read k i; k=$(echo \"$k\" | tr A-Z a-z); [ \"$k\" = fifo ] && k=pipe; echo \"$n $k:[$i]\" >> \"$out\"; }";

/// Process `pid` as the launcher laws watch it: `None` once it no longer exists,
/// `Some(true)` while it is a zombie its parent has not reaped, `Some(false)` while it runs.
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
pub(crate) const SESSION_LEADER: &str = "case $(ps -o stat= -p $$) in *s*) ;; *) exit 24 ;; esac";
