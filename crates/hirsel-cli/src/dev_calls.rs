//! Owner-only bounded dev call ring (`.hirsel-dev/calls.ring`, 32 entries / 4 MiB cap)
//! capturing wire `Call` and `Subscribe` invocations passing through `dev_session`.
//! Strictly dev-only: zero bytes are written outside `hirsel dev`.
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::VecDeque,
    fs::{self, File},
    io::{self, Read, Write},
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

pub(crate) const MAX_ENTRIES: usize = 32;
pub(crate) const MAX_BYTES: usize = 4 << 20;
pub(crate) const RING_FILE: &str = "calls.ring";

pub(crate) type SharedCallRing = Arc<Mutex<CallRing>>;

pub(crate) fn open_shared(root: &Path) -> SharedCallRing {
    Arc::new(Mutex::new(CallRing::open(root.join(RING_FILE))))
}

/// One captured dev wire invocation, with pre-call Store version and decoded JSON
/// summaries for `hirsel dev calls` and `hirsel dev replay`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct CallRecord {
    pub(crate) seq: u64,
    pub(crate) entry_path: String,
    pub(crate) entry_kind: String,
    pub(crate) args_hex: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) args_json: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) pre_call_version: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) post_call_version: Option<u64>,
    pub(crate) caller_issuer: u8,
    pub(crate) caller_subject_hex: String,
    pub(crate) outcome_tag: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) outcome_hex: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) outcome_json: Option<Value>,
    pub(crate) duration_ns: u64,
    pub(crate) recorded_at_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) trace_hex: Option<String>,
}

#[derive(Serialize, Deserialize)]
struct RingDiskImage {
    version: u32,
    next_seq: u64,
    entries: Vec<CallRecord>,
}

/// Bounded FIFO ring of recent dev calls, optionally mirrored atomically to
/// `<project>/.hirsel-dev/calls.ring` with `0o600` permissions.
pub(crate) struct CallRing {
    next_seq: u64,
    entries: VecDeque<(CallRecord, usize)>,
    total_bytes: usize,
    path: Option<PathBuf>,
}

impl Default for CallRing {
    fn default() -> Self {
        Self::in_memory()
    }
}

impl CallRing {
    pub(crate) fn in_memory() -> Self {
        Self {
            next_seq: 1,
            entries: VecDeque::new(),
            total_bytes: 0,
            path: None,
        }
    }

    pub(crate) fn open(path: PathBuf) -> Self {
        let mut ring = Self {
            next_seq: 1,
            entries: VecDeque::new(),
            total_bytes: 0,
            path: Some(path.clone()),
        };
        if let Ok(image) = read_disk_image(&path) {
            ring.next_seq = image.next_seq.max(1);
            for rec in image.entries {
                let size = encoded_size(&rec);
                if ring.entries.len() < MAX_ENTRIES && ring.total_bytes + size <= MAX_BYTES {
                    ring.total_bytes += size;
                    ring.next_seq = ring.next_seq.max(rec.seq.saturating_add(1));
                    ring.entries.push_back((rec, size));
                }
            }
        }
        ring
    }

    pub(crate) fn record(&mut self, mut rec: CallRecord) -> u64 {
        let seq = self.next_seq;
        self.next_seq = self.next_seq.saturating_add(1);
        rec.seq = seq;

        let mut size = encoded_size(&rec);
        if size > MAX_BYTES {
            // Keep bounded ring invariant even for unusually large decoded payloads.
            rec.args_json = None;
            rec.outcome_json = None;
            size = encoded_size(&rec);
        }
        if size > MAX_BYTES {
            return seq;
        }
        while self.entries.len() >= MAX_ENTRIES || self.total_bytes + size > MAX_BYTES {
            let Some((_, dropped)) = self.entries.pop_front() else {
                break;
            };
            self.total_bytes = self.total_bytes.saturating_sub(dropped);
        }
        self.total_bytes += size;
        self.entries.push_back((rec, size));
        self.flush();
        seq
    }

    pub(crate) fn list(&self) -> Vec<CallRecord> {
        self.entries.iter().map(|(rec, _)| rec.clone()).collect()
    }

    pub(crate) fn get(&self, selector: &str) -> Result<CallRecord, String> {
        if selector == "last" {
            return self
                .entries
                .back()
                .map(|(rec, _)| rec.clone())
                .ok_or_else(|| "no calls recorded in this dev session yet".to_owned());
        }
        let raw = selector.strip_prefix('#').unwrap_or(selector);
        let seq = raw
            .parse::<u64>()
            .map_err(|_| format!("invalid call selector `{selector}`; expected SEQ or `last`"))?;
        self.entries
            .iter()
            .find(|(rec, _)| rec.seq == seq)
            .map(|(rec, _)| rec.clone())
            .ok_or_else(|| format!("call #{seq} is not in the dev call ring"))
    }

    #[cfg(test)]
    pub(crate) fn total_bytes(&self) -> usize {
        self.total_bytes
    }

    fn flush(&self) {
        let Some(path) = &self.path else {
            return;
        };
        let image = RingDiskImage {
            version: 1,
            next_seq: self.next_seq,
            entries: self.list(),
        };
        let Ok(bytes) = serde_json::to_vec(&image) else {
            return;
        };
        if bytes.len() > MAX_BYTES + 4096 {
            return;
        }
        let _ = write_owner_only(path, &bytes);
    }
}

fn encoded_size(rec: &CallRecord) -> usize {
    serde_json::to_vec(rec).map_or(0, |v| v.len())
}

fn read_disk_image(path: &Path) -> io::Result<RingDiskImage> {
    let file = File::open(path)?;
    let limit = (MAX_BYTES + 65536) as u64;
    let mut bytes = Vec::new();
    file.take(limit).read_to_end(&mut bytes)?;
    serde_json::from_slice(&bytes).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}

fn write_owner_only(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut staged = tempfile::Builder::new()
        .prefix(".calls-ring-")
        .tempfile_in(parent)?;
    fs::set_permissions(staged.path(), fs::Permissions::from_mode(0o600))?;
    staged.as_file_mut().write_all(bytes)?;
    staged.as_file().sync_all()?;
    let temp = staged.into_temp_path();
    hirsel_durable_publish::durable_publish(&temp, path)?;
    let _ = temp.keep();
    Ok(())
}

/// Read persisted calls directly from `<project>/.hirsel-dev/calls.ring` when
/// no live dev session is running.
pub(crate) fn read_persisted_calls(project: &Path) -> io::Result<Option<Vec<CallRecord>>> {
    let path = project.join(".hirsel-dev").join(RING_FILE);
    match read_disk_image(&path) {
        Ok(image) => Ok(Some(image.entries)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

pub(crate) fn format_call_line(rec: &CallRecord) -> String {
    let args = rec
        .args_json
        .as_ref()
        .map(compact_json)
        .unwrap_or_else(|| format!("0x{}", rec.args_hex));
    let ver = rec
        .pre_call_version
        .map(|v| format!("@v{v}"))
        .unwrap_or_else(|| "@latest".into());
    let outcome = match (&rec.outcome_tag[..], &rec.outcome_json) {
        ("Returned", Some(v)) => compact_json(v),
        (tag, Some(v)) => format!("{tag}({})", compact_json(v)),
        (tag, None) => tag.to_owned(),
    };
    let ms = rec.duration_ns as f64 / 1_000_000.0;
    format!(
        "#{} [{}] {} {} {} -> {} {:.2}ms",
        rec.seq, rec.entry_kind, rec.entry_path, args, ver, outcome, ms
    )
}

fn compact_json(v: &Value) -> String {
    let raw = serde_json::to_string(v).unwrap_or_default();
    if raw.len() <= 120 {
        raw
    } else {
        let mut cut: String = raw.chars().take(117).collect();
        cut.push_str("...");
        cut
    }
}
