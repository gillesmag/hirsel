//! The launcher's `STATE/runtime.json` ownership stamp (launch.md "Place directories",
//! 9424 §11.8).
//!
//! Written atomically at launcher start (temporary file in `STATE`, sync, rename) with
//! `{ pid, boot_id, start_time_ticks, endpoint, canonical_root }`. A process owns the
//! stamp only while that `pid` exists, the current kernel `boot_id` matches, and field 22
//! of its process stat equals `start_time_ticks`, so a recycled PID or a stamp from an
//! earlier boot is read as dead. An old or malformed stamp is refused.
use crate::host::{current_boot_id, process_start_ticks};
use rustix::fs::{FileType, Mode, OFlags};
use serde::{Deserialize, Serialize};
use std::fs::File;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

pub(crate) const STAMP_FILE: &str = "runtime.json";
const MAX_STAMP_BYTES: u64 = 16 * 1024;
const DRAIN_POLL_INTERVAL: Duration = Duration::from_millis(25);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RuntimeStamp {
    pub(crate) pid: u32,
    pub(crate) boot_id: String,
    pub(crate) start_time_ticks: u64,
    pub(crate) endpoint: String,
    pub(crate) canonical_root: String,
}

/// Removes `STATE/runtime.json` on clean launcher exit (held before `_lock` so removal
/// happens while the launcher lock is still held).
pub(crate) struct RuntimeStampGuard {
    path: Option<PathBuf>,
}

/// Outcome of [`start_or_reuse`]: either an already-live, responding daemon was reused,
/// or this process claimed ownership and wrote a fresh `STATE/runtime.json`.
pub(crate) enum StartOrReuse {
    Reused(RuntimeStamp),
    Started(RuntimeStampGuard),
}

impl Drop for RuntimeStampGuard {
    fn drop(&mut self) {
        if let Some(path) = self.path.take() {
            let _ = std::fs::remove_file(path);
        }
    }
}

fn read_stamp(path: &Path) -> io::Result<Option<RuntimeStamp>> {
    let fd = match rustix::fs::open(
        path,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    ) {
        Ok(fd) => fd,
        Err(rustix::io::Errno::NOENT) => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    let stat = rustix::fs::fstat(&fd)?;
    if FileType::from_raw_mode(stat.st_mode as _) != FileType::RegularFile {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("{} is not a regular file", path.display()),
        ));
    }
    let mut raw = String::new();
    let mut limited = File::from(fd).take(MAX_STAMP_BYTES + 1);
    limited.read_to_string(&mut raw)?;
    if raw.len() as u64 > MAX_STAMP_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("{} exceeds {MAX_STAMP_BYTES} bytes", path.display()),
        ));
    }
    let stamp: RuntimeStamp = serde_json::from_str(&raw).map_err(|error| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("unsupported {}: {error}", path.display()),
        )
    })?;
    if stamp.pid == 0
        || stamp.boot_id.is_empty()
        || stamp.start_time_ticks == 0
        || !Path::new(&stamp.endpoint).is_absolute()
        || !Path::new(&stamp.canonical_root).is_absolute()
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("invalid fields in {}", path.display()),
        ));
    }
    Ok(Some(stamp))
}

fn is_live(stamp: &RuntimeStamp, boot_id: &str) -> io::Result<bool> {
    if stamp.boot_id != boot_id {
        return Ok(false);
    }
    Ok(process_start_ticks(stamp.pid)? == Some(stamp.start_time_ticks))
}

/// Resolve `state`, read `STATE/runtime.json`, and return it when its recorded owner is
/// still alive. Returns `Ok(None)` when absent or dead; refuses an old or corrupt stamp.
pub(crate) fn live_owner(state: &Path) -> io::Result<Option<RuntimeStamp>> {
    let Some(boot_id) = current_boot_id()? else {
        return Ok(None);
    };
    let canonical = match state.canonicalize() {
        Ok(c) => c,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    let Some(stamp) = read_stamp(&canonical.join(STAMP_FILE))? else {
        return Ok(None);
    };
    Ok(is_live(&stamp, &boot_id)?.then_some(stamp))
}

/// Wait up to `timeout` for the process recorded in `stamp` to exit (PID-reuse-safe via
/// `boot_id` and `start_time_ticks`). Returns `Ok(true)` once the owner is no longer live,
/// `Ok(false)` if it is still live after `timeout`.
pub(crate) fn wait_for_owner_exit(stamp: &RuntimeStamp, timeout: Duration) -> io::Result<bool> {
    let Some(boot_id) = current_boot_id()? else {
        return Ok(true);
    };
    let deadline = Instant::now() + timeout;
    loop {
        if !is_live(stamp, &boot_id)? {
            return Ok(true);
        }
        let now = Instant::now();
        if now >= deadline {
            return Ok(false);
        }
        std::thread::sleep(DRAIN_POLL_INTERVAL.min(deadline.saturating_duration_since(now)));
    }
}

fn write_self_stamp(
    canonical: &Path,
    stamp_path: &Path,
    boot_id: String,
    endpoint_str: &str,
) -> io::Result<RuntimeStampGuard> {
    let canonical_str = canonical.to_str().ok_or_else(|| {
        io::Error::new(io::ErrorKind::InvalidInput, "STATE path is not valid UTF-8")
    })?;
    let pid = std::process::id();
    let start_time_ticks = process_start_ticks(pid)?
        .ok_or_else(|| io::Error::other("cannot read own start_time_ticks"))?;
    let stamp = RuntimeStamp {
        pid,
        boot_id,
        start_time_ticks,
        endpoint: endpoint_str.to_owned(),
        canonical_root: canonical_str.to_owned(),
    };
    let mut staged = tempfile::NamedTempFile::new_in(canonical)?;
    serde_json::to_writer(&mut staged, &stamp)?;
    let (_, staged_path) = staged.into_parts();
    hirsel_host_tools::durable_publish(&staged_path, stamp_path)?;
    staged_path.keep()?;
    Ok(RuntimeStampGuard {
        path: Some(stamp_path.to_path_buf()),
    })
}

/// Rivet-style `start_or_reuse` (9424 §11.8, 9426):
/// - If `STATE/runtime.json` names a live owner (matching `boot_id` and `start_time_ticks`)
///   and `probe(&stamp.endpoint)` succeeds, reuse that owner (`StartOrReuse::Reused`).
/// - If a live owner is present but not accepting requests (draining), wait boundedly up to
///   `drain_wait` for it to exit; if it exits in time, replace the stamp and start.
/// - If the stamp is absent or names a dead/recycled/prior-boot PID, replace it and start.
/// - An unknown-field or corrupt stamp is always refused (`InvalidData`).
pub(crate) fn start_or_reuse(
    state: &Path,
    endpoint: &Path,
    drain_wait: Duration,
    probe: impl Fn(&str) -> bool,
) -> io::Result<StartOrReuse> {
    let Some(boot_id) = current_boot_id()? else {
        return Ok(StartOrReuse::Started(RuntimeStampGuard { path: None }));
    };
    let canonical = state.canonicalize()?;
    let endpoint = std::path::absolute(endpoint)?;
    let endpoint_str = endpoint.to_str().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "operator endpoint path is not valid UTF-8",
        )
    })?;
    let stamp_path = canonical.join(STAMP_FILE);
    if let Some(existing) = read_stamp(&stamp_path)?
        && is_live(&existing, &boot_id)?
    {
        if probe(&existing.endpoint) {
            return Ok(StartOrReuse::Reused(existing));
        }
        // Owner is live but not responding on its control endpoint: wait boundedly for drain.
        if !wait_for_owner_exit(&existing, drain_wait)? {
            if probe(&existing.endpoint) {
                return Ok(StartOrReuse::Reused(existing));
            }
            return Err(io::Error::new(
                io::ErrorKind::AddrInUse,
                format!(
                    "{} is owned by draining pid {} (did not exit within {}ms)",
                    canonical.display(),
                    existing.pid,
                    drain_wait.as_millis()
                ),
            ));
        }
    }
    let guard = write_self_stamp(&canonical, &stamp_path, boot_id, endpoint_str)?;
    Ok(StartOrReuse::Started(guard))
}

pub(crate) fn acquire(state: &Path, endpoint: &Path) -> io::Result<RuntimeStampGuard> {
    let Some(boot_id) = current_boot_id()? else {
        return Ok(RuntimeStampGuard { path: None });
    };
    let canonical = state.canonicalize()?;
    let endpoint = std::path::absolute(endpoint)?;
    let endpoint_str = endpoint.to_str().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "operator endpoint path is not valid UTF-8",
        )
    })?;
    let stamp_path = canonical.join(STAMP_FILE);
    if let Some(existing) = read_stamp(&stamp_path)?
        && is_live(&existing, &boot_id)?
    {
        return Err(io::Error::new(
            io::ErrorKind::AddrInUse,
            format!("{} is owned by pid {}", canonical.display(), existing.pid),
        ));
    }
    write_self_stamp(&canonical, &stamp_path, boot_id, endpoint_str)
}

#[cfg(test)]
mod tests {
    use crate::host::parse_proc_stat;

    #[test]
    fn proc_stat_parser_handles_parens_and_spaces_in_comm() {
        let line = "42 (weird (proc) name) S 1 42 42 0 -1 4194304 10 0 0 0 1 2 0 0 20 0 1 0 987654321 100 50";
        assert_eq!(parse_proc_stat(line), Some(('S', 987_654_321)));
        let zombie = "42 (z) Z 1 42 42 0 -1 4194304 10 0 0 0 1 2 0 0 20 0 1 0 12345 100 50";
        assert_eq!(parse_proc_stat(zombie), Some(('Z', 12_345)));
    }
}
