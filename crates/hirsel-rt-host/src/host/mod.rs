//! The runtime's host seam: one Hirsel-owned interface per concern (durable
//! sync, file status, clocks, confined paths, child processes), with one provider per host
//! OS chosen at compile time. Readiness lives in `hirsel_rt_reactor::ready`. No
//! runtime site waits on an address yet, so the seam has no address wait.
pub mod compiler;
#[cfg(target_vendor = "apple")]
mod darwin;
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub mod exec_helper;
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod exec_supervisor;
/// The direct Front entry reserves descriptor zero for its reload wake.
#[cfg(target_os = "linux")]
mod front_reload;
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(crate) mod pty;
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub use exec_helper::embed_grants as embed_exec;
/// The `main` of the shipped `hirsel-exec-helper` executable (EMB-3).
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub use exec_helper::main as exec_helper_main;
#[cfg(all(feature = "unit-check", any(target_os = "linux", target_os = "macos")))]
pub use exec_supervisor::checks::check_custody_schedules;
/// EMB-7: an iOS launch refuses every Exec grant before this.
#[cfg(target_os = "ios")]
pub fn embed_exec(
    _: &[hirsel_core_net::exec::Request],
    _: &[u8],
    _: u32,
    _: &std::sync::Arc<hirsel_rt_kernel::run_stop::Execution>,
) -> Result<Box<[crate::exec::Grant]>, String> {
    Ok(Box::default())
}
pub(crate) mod front_rights;
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub mod ingress;
pub mod inherited;
#[cfg(not(any(target_os = "linux", target_os = "macos")))]
pub mod ingress {
    /// No supervised ingress exists on this host.
    /// # Safety
    /// Callers meet the supervised hosts' single-threaded startup rule.
    pub(crate) unsafe fn bootstrap() -> std::io::Result<()> {
        Ok(())
    }

    pub fn take_right(_transfer: u64, _role: u64) -> Option<std::os::fd::OwnedFd> {
        None
    }
}
pub mod handover;
pub(crate) mod link_rights;
#[cfg(target_os = "linux")]
pub mod linux;
pub(crate) mod places_watch;
pub mod resolver;
pub(crate) mod tcp_options;
pub(crate) mod tcp_stamps;
pub mod trust;
#[cfg(target_os = "linux")]
pub use linux::file::register_file_buffers;

pub(crate) const TIED_FILE_WRITES: bool = cfg!(target_os = "linux");

pub(crate) fn dir_windows_backed(directory: std::os::fd::BorrowedFd<'_>) -> std::io::Result<bool> {
    #[cfg(target_os = "linux")]
    return linux::wsl_mount::windows_backed(directory).map(|kind| kind.is_some());
    #[cfg(target_vendor = "apple")]
    {
        let _ = directory;
        Ok(false)
    }
}

/// The image file this process runs as the kernel names it, with the device and inode the
/// kernel holds for it when the platform reports them.
pub(crate) fn running_image() -> std::io::Result<(std::path::PathBuf, Option<(u64, u64)>)> {
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::MetadataExt;
        let running = std::fs::metadata("/proc/self/exe")?;
        let path = std::fs::read_link("/proc/self/exe")?;
        Ok((path, Some((running.dev(), running.ino()))))
    }
    #[cfg(target_os = "macos")]
    {
        Ok((path::canonicalize(&std::env::current_exe()?)?, None))
    }
    // An iOS start is an in-process embedded launch, which has no installation; EMB never
    // names the app's image (`_NSGetExecutablePath`).
    #[cfg(target_os = "ios")]
    Err(std::io::ErrorKind::Unsupported.into())
}

pub(crate) fn write_ring() -> std::io::Result<bool> {
    #[cfg(target_os = "linux")]
    return linux::file::write_ring();
    #[cfg(target_vendor = "apple")]
    Ok(hirsel_rt_kernel::units::uses_file_ring())
}
#[cfg(target_vendor = "apple")]
use darwin as provider;
#[cfg(target_os = "linux")]
use linux as provider;

#[cfg(feature = "unit-check")]
pub use provider::HOST_TARGET;
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub use provider::exec;
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(crate) use provider::unix;
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(crate) use provider::unix::Endpoint as UnixEndpoint;
#[cfg(target_os = "macos")]
pub(crate) use provider::{exec_custody, exec_trampoline};
#[cfg(target_os = "ios")]
pub(crate) type UnixEndpoint = std::convert::Infallible;

pub mod unix_api;
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod unix_native;
pub use provider::{file, path, stat::stat, sync};

/// A terminal's size as `cols | rows << 16` from `TIOCGWINSZ`, zero when the
/// descriptor answers no size or either dimension is zero. Linux and Darwin
/// share the call; only the request constant differs, and libc names it.
pub(crate) fn terminal_size(fd: i32) -> u64 {
    if fd < 0 {
        return 0;
    }
    // SAFETY: TIOCGWINSZ writes one winsize into the pointed-to struct.
    let mut size: libc::winsize = unsafe { std::mem::zeroed() };
    if unsafe { libc::ioctl(fd, libc::TIOCGWINSZ, &raw mut size) } != 0
        || size.ws_col == 0
        || size.ws_row == 0
    {
        return 0;
    }
    u64::from(size.ws_col) | u64::from(size.ws_row) << 16
}

/// Current process resident set in KiB, or zero if the host query failed.
pub fn resident_kib() -> u64 {
    hirsel_rt_kernel::host::sys::resident_bytes().unwrap_or(0) / 1024
}

/// Extra process status for a memory refusal, where the host exposes it.
pub fn memory_diagnostics() -> String {
    #[cfg(target_os = "linux")]
    {
        let status = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
        match std::fs::read_to_string("/proc/self/maps") {
            Ok(maps) => format!("{} mappings\n{status}", maps.lines().count()),
            Err(_) => status,
        }
    }
    #[cfg(not(target_os = "linux"))]
    String::new()
}

/// Mapping permission string (e.g. `"r--p"`) containing `addr` on Linux, or `None`.
pub fn mapping_perms(addr: usize) -> Option<String> {
    #[cfg(target_os = "linux")]
    {
        let maps = std::fs::read_to_string("/proc/self/maps").ok()?;
        maps.lines().find_map(|line| {
            let mut parts = line.split_whitespace();
            let (lo, hi) = parts.next()?.split_once('-')?;
            let lo = usize::from_str_radix(lo, 16).ok()?;
            let hi = usize::from_str_radix(hi, 16).ok()?;
            (lo <= addr && addr < hi).then(|| parts.next().unwrap_or("").to_string())
        })
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = addr;
        None
    }
}

#[cfg(all(hirsel_fault_laws, any(target_os = "linux", target_os = "macos")))]
pub(crate) mod disk_fault;
