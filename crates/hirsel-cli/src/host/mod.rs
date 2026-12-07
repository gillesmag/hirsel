//! OS-specific process launch, filesystem notifications and test fixtures.
#[cfg(target_os = "linux")]
#[path = "linux/dev_watch.rs"]
pub(crate) mod dev_watch;
#[cfg(target_os = "macos")]
#[path = "darwin/dev_watch.rs"]
pub(crate) mod dev_watch;
#[cfg(target_os = "linux")]
#[path = "linux/spawn.rs"]
pub(crate) mod spawn;
#[cfg(target_os = "macos")]
#[path = "darwin/spawn.rs"]
pub(crate) mod spawn;
pub(crate) mod wsl_storage;

#[cfg(all(test, target_os = "linux"))]
#[path = "linux/mod.rs"]
pub(crate) mod fixtures;
#[cfg(all(test, target_os = "macos"))]
#[path = "darwin/mod.rs"]
pub(crate) mod fixtures;

pub(crate) fn disable_pairing_core_dumps() -> std::io::Result<()> {
    let limit = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    // SAFETY: setrlimit reads one initialized limit for the calling process.
    if unsafe { libc::setrlimit(libc::RLIMIT_CORE, &limit) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    // A piped Linux core handler may ignore RLIMIT_CORE.
    #[cfg(target_os = "linux")]
    if unsafe { libc::prctl(libc::PR_SET_DUMPABLE, 0usize, 0usize, 0usize, 0usize) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

/// Linux's fd path is short. A Darwin runtime directory can fill sun_path
/// by itself, so name only the leaf on a thread rooted at the held directory.
pub(crate) fn with_socket_path<T: Send>(
    directory: &std::fs::File,
    leaf: &std::path::Path,
    operation: impl FnOnce(&std::path::Path) -> std::io::Result<T> + Send,
) -> std::io::Result<T> {
    let path = hirsel_host_tools::fd_path(directory)?.join(leaf);
    #[cfg(target_os = "macos")]
    if std::os::unix::net::SocketAddr::from_pathname(&path).is_err() {
        use std::os::fd::AsFd;
        return hirsel_core_net::unix::in_directory(directory.as_fd(), || operation(leaf));
    }
    operation(&path)
}

/// The installed system service separates its launcher from the workload subtree.
#[cfg(target_os = "linux")]
pub(crate) fn workload_delegation(member: &std::path::Path) -> Option<&std::path::Path> {
    use std::os::fd::AsRawFd;
    if member.file_name()? != "hirsel-launcher" {
        return None;
    }
    let unit = member.parent()?;
    let directory = std::fs::File::open(unit).ok()?;
    let mut value = 0u8;
    // SAFETY: the live directory descriptor and the one-byte output outlive the call.
    let n = unsafe {
        libc::fgetxattr(
            directory.as_raw_fd(),
            c"user.delegate".as_ptr(),
            (&raw mut value).cast(),
            1,
        )
    };
    if n != 1 || value != b'1' {
        return None;
    }
    Some(unit)
}

#[cfg(target_os = "macos")]
pub(crate) fn workload_delegation(_: &std::path::Path) -> Option<&std::path::Path> {
    None
}

pub(crate) mod fleet_clock;
pub(crate) mod secret_prompt;

#[cfg(target_os = "linux")]
pub(crate) fn exchange_control_store(dir: &std::fs::File) -> std::io::Result<()> {
    // Both names are in the pinned state directory. Linux atomically exchanges
    // a nonempty directory with a regular file, without a missing-name interval.
    let fd = std::os::fd::AsRawFd::as_raw_fd(dir);
    #[expect(
        clippy::disallowed_methods,
        reason = "durable exchange by hand: retired-control was durably published, dir synced below"
    )]
    let result = unsafe {
        libc::renameat2(
            fd,
            c"retired-control".as_ptr(),
            fd,
            c"store".as_ptr(),
            libc::RENAME_EXCHANGE,
        )
    };
    if result != 0 {
        return Err(std::io::Error::last_os_error());
    }
    dir.sync_all()
}

#[cfg(not(target_os = "linux"))]
pub(crate) fn exchange_control_store(_: &std::fs::File) -> std::io::Result<()> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "Bare-Box activation requires Linux",
    ))
}

/// The current kernel boot id (`Some` on Linux, `None` on hosts whose runtime stamp is not
/// built yet; 9424 §11.8).
#[cfg(target_os = "linux")]
pub(crate) fn current_boot_id() -> std::io::Result<Option<String>> {
    let id = std::fs::read_to_string("/proc/sys/kernel/random/boot_id")?;
    let trimmed = id.trim();
    if trimmed.is_empty() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "empty kernel boot_id",
        ));
    }
    Ok(Some(trimmed.to_owned()))
}

#[cfg(not(target_os = "linux"))]
pub(crate) fn current_boot_id() -> std::io::Result<Option<String>> {
    Ok(None)
}

/// The host's memory budget in bytes for Fleet move scoring (SPEC 9424 §11.7):
/// the smaller of cgroup v2 `memory.max` (when numeric) and `/proc/meminfo` `MemTotal`, or 0
/// when neither can be read.
#[cfg(target_os = "linux")]
pub(crate) fn host_memory_capacity_bytes() -> u64 {
    let meminfo = std::fs::read_to_string("/proc/meminfo")
        .ok()
        .and_then(|text| {
            text.lines().find_map(|line| {
                let rest = line.strip_prefix("MemTotal:")?;
                let kb = rest.split_whitespace().next()?.parse::<u64>().ok()?;
                kb.checked_mul(1024)
            })
        });
    let cgroup = std::fs::read_to_string("/sys/fs/cgroup/memory.max")
        .ok()
        .and_then(|text| text.trim().parse::<u64>().ok())
        .filter(|&bytes| bytes > 0);
    match (meminfo, cgroup) {
        (Some(a), Some(b)) => a.min(b),
        (Some(a), None) => a,
        (None, Some(b)) => b,
        (None, None) => 0,
    }
}

#[cfg(not(target_os = "linux"))]
pub(crate) fn host_memory_capacity_bytes() -> u64 {
    0
}

/// Start ticks of a live non-zombie process `pid` (field 22 of `/proc/<pid>/stat` on Linux).
pub(crate) fn process_start_ticks(pid: u32) -> std::io::Result<Option<u64>> {
    match inspect_process(pid as libc::pid_t)? {
        ProcessLiveness::Alive { starttime } => Ok(starttime),
        ProcessLiveness::Exited(_) => Ok(None),
    }
}

/// Make `command`'s child die with this process, so an installer killed mid-join leaves
/// no staged Catalog holding the pending host's Store against the next attempt.
#[cfg(target_os = "linux")]
pub(crate) fn kill_with_parent(command: &mut std::process::Command) {
    use std::os::unix::process::CommandExt;
    // SAFETY: prctl with PR_SET_PDEATHSIG reads one integer signal argument and is
    // async-signal-safe.
    unsafe {
        command.pre_exec(|| {
            if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) != 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
}

/// Bare-Box joins run only under a Linux system manager.
#[cfg(not(target_os = "linux"))]
pub(crate) fn kill_with_parent(_: &mut std::process::Command) {}

/// Liveness snapshot of another process on the local host.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ProcessLiveness {
    /// Process is still running; `starttime` detects PID reuse when available.
    Alive { starttime: Option<u64> },
    /// Process exited (optionally carrying a single-char state such as `'Z'`/`'X'`).
    Exited(Option<char>),
}

/// Parse `(state, starttime)` from a Linux `stat` record (`<pid> (<comm>) <state> ...`).
pub(crate) fn parse_proc_stat(stat: &str) -> Option<(char, u64)> {
    let after_comm = stat.rsplit_once(')')?.1;
    let mut fields = after_comm.split_ascii_whitespace();
    let state = fields.next()?.chars().next()?;
    // Field 3 is `state` (index 0); field 22 is `starttime` (index 19, 18 skips after `state`).
    let starttime = fields.nth(18)?.parse::<u64>().ok()?;
    Some((state, starttime))
}

fn pid_exists(pid: libc::pid_t) -> bool {
    // SAFETY: kill(pid, 0) checks process existence without delivering a signal.
    if unsafe { libc::kill(pid, 0) } == 0 {
        return true;
    }
    std::io::Error::last_os_error().raw_os_error() != Some(libc::ESRCH)
}

#[cfg(target_os = "linux")]
pub(crate) fn inspect_process(pid: libc::pid_t) -> std::io::Result<ProcessLiveness> {
    let path = format!("/proc/{pid}/stat");
    match std::fs::read_to_string(&path) {
        Ok(stat) => {
            if let Some((state, starttime)) = parse_proc_stat(&stat) {
                if matches!(state, 'Z' | 'X' | 'x') {
                    return Ok(ProcessLiveness::Exited(Some(state)));
                }
                Ok(ProcessLiveness::Alive {
                    starttime: Some(starttime),
                })
            } else {
                Ok(ProcessLiveness::Alive { starttime: None })
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(ProcessLiveness::Exited(None)),
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
            if pid_exists(pid) {
                Ok(ProcessLiveness::Alive { starttime: None })
            } else {
                Ok(ProcessLiveness::Exited(None))
            }
        }
        Err(e) => Err(e),
    }
}

#[cfg(target_os = "macos")]
pub(crate) fn inspect_process(pid: libc::pid_t) -> std::io::Result<ProcessLiveness> {
    const SZOMB: u32 = 5;
    if !pid_exists(pid) {
        return Ok(ProcessLiveness::Exited(None));
    }
    // SAFETY: an all-zero proc_bsdinfo is a valid output buffer for proc_pidinfo.
    let mut info: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
    let size = std::mem::size_of::<libc::proc_bsdinfo>() as libc::c_int;
    let read =
        unsafe { libc::proc_pidinfo(pid, libc::PROC_PIDTBSDINFO, 0, (&raw mut info).cast(), size) };
    if read != size {
        return if pid_exists(pid) {
            Ok(ProcessLiveness::Alive { starttime: None })
        } else {
            Ok(ProcessLiveness::Exited(None))
        };
    }
    if info.pbi_status == SZOMB {
        return Ok(ProcessLiveness::Exited(Some('Z')));
    }
    let starttime = info
        .pbi_start_tvsec
        .wrapping_mul(1_000_000)
        .wrapping_add(info.pbi_start_tvusec);
    Ok(ProcessLiveness::Alive {
        starttime: Some(starttime),
    })
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
pub(crate) fn inspect_process(pid: libc::pid_t) -> std::io::Result<ProcessLiveness> {
    if pid_exists(pid) {
        Ok(ProcessLiveness::Alive { starttime: None })
    } else {
        Ok(ProcessLiveness::Exited(None))
    }
}
