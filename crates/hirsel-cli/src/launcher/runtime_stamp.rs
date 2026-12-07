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

pub(crate) const STAMP_FILE: &str = "runtime.json";
const MAX_STAMP_BYTES: u64 = 16 * 1024;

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
pub(super) struct RuntimeStampGuard {
    path: Option<PathBuf>,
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
#[cfg(test)]
pub(crate) fn live_owner(state: &Path) -> io::Result<Option<RuntimeStamp>> {
    let Some(boot_id) = current_boot_id()? else {
        return Ok(None);
    };
    let canonical = state.canonicalize()?;
    let Some(stamp) = read_stamp(&canonical.join(STAMP_FILE))? else {
        return Ok(None);
    };
    Ok(is_live(&stamp, &boot_id)?.then_some(stamp))
}

pub(super) fn acquire(state: &Path, endpoint: &Path) -> io::Result<RuntimeStampGuard> {
    let Some(boot_id) = current_boot_id()? else {
        return Ok(RuntimeStampGuard { path: None });
    };
    let canonical = state.canonicalize()?;
    let canonical_str = canonical.to_str().ok_or_else(|| {
        io::Error::new(io::ErrorKind::InvalidInput, "STATE path is not valid UTF-8")
    })?;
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
    let mut staged = tempfile::NamedTempFile::new_in(&canonical)?;
    serde_json::to_writer(&mut staged, &stamp)?;
    let (_, staged_path) = staged.into_parts();
    hirsel_host_tools::durable_publish(&staged_path, &stamp_path)?;
    staged_path.keep()?;
    Ok(RuntimeStampGuard {
        path: Some(stamp_path),
    })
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
