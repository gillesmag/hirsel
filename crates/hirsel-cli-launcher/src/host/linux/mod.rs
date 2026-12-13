use std::os::fd::RawFd;
pub(crate) const RUNTIME_LIBRARIES: &[&str] =
    &["-lgcc_s", "-lpthread", "-ldl", "-lm", "-lrt", "-lutil"];

pub(crate) const FD_REPORT: &str =
    "[ -e /proc/$$/fd/$n ] && echo \"$n $(readlink /proc/$$/fd/$n)\" >> \"$out\"";

pub(crate) fn zombie(pid: libc::pid_t) -> Option<bool> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    Some(
        stat.rsplit_once(") ")
            .is_some_and(|(_, state)| state.starts_with('Z')),
    )
}

pub(crate) fn fd_report(fd: RawFd) -> String {
    std::fs::read_link(format!("/proc/self/fd/{fd}"))
        .unwrap()
        .to_str()
        .unwrap()
        .to_owned()
}

pub(crate) const SESSION_LEADER: &str = "read -r pid name state parent pgrp sid rest < /proc/$$/stat; test \"$sid\" = \"$$\" || exit 24";
