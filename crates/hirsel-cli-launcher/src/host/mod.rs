#[cfg(target_os = "linux")]
#[path = "linux/spawn.rs"]
pub mod spawn;
#[cfg(target_os = "macos")]
#[path = "darwin/spawn.rs"]
pub mod spawn;
pub mod wsl_storage;

#[cfg(all(test, target_os = "linux"))]
#[path = "linux/mod.rs"]
pub mod fixtures;
#[cfg(all(test, target_os = "macos"))]
#[path = "darwin/mod.rs"]
pub mod fixtures;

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
pub fn with_socket_path<T: Send>(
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

pub(crate) fn connect_socket(
    directory: &std::path::Path,
    name: &str,
) -> std::io::Result<std::os::unix::net::UnixStream> {
    let dir = std::fs::File::open(directory)?;
    with_socket_path(&dir, std::path::Path::new(name), |socket| {
        std::os::unix::net::UnixStream::connect(socket)
    })
}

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

pub(crate) fn process_start_ticks(pid: u32) -> std::io::Result<Option<u64>> {
    match inspect_process(pid as libc::pid_t)? {
        ProcessLiveness::Alive { starttime } => Ok(starttime),
        ProcessLiveness::Exited(_) => Ok(None),
    }
}

#[cfg(target_os = "linux")]
pub(crate) fn system_nofile_limit() -> std::io::Result<u64> {
    std::fs::read_to_string("/proc/sys/fs/nr_open")?
        .trim()
        .parse()
        .map_err(std::io::Error::other)
}

#[cfg(not(target_os = "linux"))]
pub(crate) fn system_nofile_limit() -> std::io::Result<u64> {
    Err(std::io::ErrorKind::Unsupported.into())
}

#[cfg(target_os = "linux")]
pub(crate) fn process_command_line(pid: std::num::NonZeroU32) -> std::io::Result<Vec<u8>> {
    std::fs::read(format!("/proc/{pid}/cmdline"))
}

#[cfg(not(target_os = "linux"))]
pub(crate) fn process_command_line(_: std::num::NonZeroU32) -> std::io::Result<Vec<u8>> {
    Err(std::io::ErrorKind::Unsupported.into())
}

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

#[cfg(not(target_os = "linux"))]
pub(crate) fn kill_with_parent(_: &mut std::process::Command) {}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ProcessLiveness {
    Alive { starttime: Option<u64> },
    Exited(Option<char>),
}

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

/// A Darwin kill reaches the child session's process group. On Linux the
/// pidfd pins only the leader, so descendant custody needs a cgroup.
pub(crate) const KILL_INCLUDES_GROUP: bool = cfg!(target_os = "macos");

#[cfg(test)]
pub(crate) const TCP_RX_STAMPS: bool = cfg!(target_os = "linux");

#[cfg(test)]
pub(crate) fn enable_software_rx_stamps(socket: &std::net::TcpStream) {
    #[cfg(target_os = "linux")]
    {
        use std::os::fd::AsRawFd;
        let flags = 24i32;
        // SAFETY: Linux RX software timestamping on this owned TCP stream.
        assert_eq!(
            unsafe {
                libc::setsockopt(
                    socket.as_raw_fd(),
                    libc::SOL_SOCKET,
                    libc::SO_TIMESTAMPING,
                    (&raw const flags).cast(),
                    4,
                )
            },
            0
        );
    }
    #[cfg(target_os = "macos")]
    panic!("RX timestamping unsupported on {socket:?}");
}
