use std::os::fd::RawFd;
mod lsp_test;
pub(crate) use lsp_test::offline_editor;
/// What a C driver links after the runtime archive for a program the launcher
/// laws build by hand: the C library's split-out parts.
pub(crate) const RUNTIME_LIBRARIES: &[&str] =
    &["-lgcc_s", "-lpthread", "-ldl", "-lm", "-lrt", "-lutil"];

/// A shell fragment that appends `<n> <kind>:[<id>]` to `$out` for each open
/// descriptor `$n` (launcher laws).
pub(crate) const FD_REPORT: &str =
    "[ -e /proc/$$/fd/$n ] && echo \"$n $(readlink /proc/$$/fd/$n)\" >> \"$out\"";

/// Process `pid` as the launcher laws watch it: `None` once it no longer exists,
/// `Some(true)` while it is a zombie its parent has not reaped, `Some(false)` while it runs.
pub(crate) fn zombie(pid: libc::pid_t) -> Option<bool> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    Some(
        stat.rsplit_once(") ")
            .is_some_and(|(_, state)| state.starts_with('Z')),
    )
}

/// `<kind>:[<id>]` of this process's descriptor `fd`, as FD_REPORT writes it.
pub(crate) fn fd_report(fd: RawFd) -> String {
    std::fs::read_link(format!("/proc/self/fd/{fd}"))
        .unwrap()
        .to_str()
        .unwrap()
        .to_owned()
}

/// A shell fragment that exits 24 unless the shell running it leads its own
/// session (launcher laws).
pub(crate) const SESSION_LEADER: &str = "read -r pid name state parent pgrp sid rest < /proc/$$/stat; test \"$sid\" = \"$$\" || exit 24";
