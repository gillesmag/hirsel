//! Debug tapes are owned by an invocation, not by a test or its result cache.
use super::failure::{Repro, quote};
use super::identity::InstancePlan;
use super::launch::LaunchSpec;
use super::{Engine, TestOutcome};
use hirsel_core_ids::DefPath;
use hirsel_store::collect::TestReport;
use std::fs::{self, File, OpenOptions};
use std::io;
use std::os::unix::fs::{FileExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

pub const DEFAULT_DEBUG_REPORT_BYTES: u64 = 128 << 20;
pub const REPORT_FULL: &str = "the debug report byte limit is exhausted";

/// The report lock stays with this owner through output handback. Workspace
/// members share it, its byte budget and its row ordinals.
#[derive(Clone)]
pub struct DebugReport(Arc<Report>);

struct Report {
    cache: PathBuf,
    limit: u64,
    directory: OnceLock<Result<TestReport, String>>,
    remaining: Mutex<u64>,
    next: Mutex<usize>,
}

impl DebugReport {
    pub fn new(cache: PathBuf, limit: u64) -> Self {
        Self::with_file_limit(cache, limit, limit)
    }

    pub fn with_file_limit(cache: PathBuf, limit: u64, file_limit: u64) -> Self {
        Self(Arc::new(Report {
            cache,
            limit: file_limit.min(limit),
            directory: OnceLock::new(),
            remaining: Mutex::new(limit),
            next: Mutex::new(0),
        }))
    }

    pub(super) fn rows(&self, count: usize) -> usize {
        let mut next = self.0.next.lock().unwrap();
        let first = *next;
        *next += count;
        first
    }

    pub fn remaining(&self) -> u64 {
        *self.0.remaining.lock().unwrap()
    }

    pub fn release(tape: &Path) -> String {
        let cache = tape.ancestors().nth(3).expect("a published report tape");
        format!(
            "hirsel cache gc --test-reports --test-cache {}",
            quote(&cache.to_string_lossy())
        )
    }

    fn directory(&self) -> Result<&Path, String> {
        self.0
            .directory
            .get_or_init(|| TestReport::begin(&self.0.cache).map_err(|e| e.to_string()))
            .as_ref()
            .map(TestReport::path)
            .map_err(Clone::clone)
    }

    fn stage(&self) -> Result<Pending, String> {
        if self.remaining() == 0 {
            return Err(REPORT_FULL.into());
        }
        let staging = tempfile::Builder::new()
            .prefix(".tape-")
            .tempdir_in(self.directory()?)
            .map_err(|e| e.to_string())?;
        let partial = staging.path().join("recording");
        Ok(Pending {
            partial,
            _staging: staging,
        })
    }

    /// The caller has checked the transport length and digest. Both local and
    /// imported files go through the same complete-tape and retention checks.
    pub fn import(&self, ordinal: usize, bytes: &[u8]) -> Result<PathBuf, String> {
        if bytes.len() as u64 > self.remaining() {
            return Err(REPORT_FULL.into());
        }
        let pending = self.stage()?;
        use io::Write;
        OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&pending.partial)
            .and_then(|mut file| file.write_all(bytes))
            .map_err(|e| format!("writing the tape: {e}"))?;
        self.publish(ordinal, pending)
    }

    fn publish(&self, ordinal: usize, pending: Pending) -> Result<PathBuf, String> {
        let file = File::open(&pending.partial).map_err(|e| format!("opening the tape: {e}"))?;
        let metadata = file.metadata().map_err(|e| e.to_string())?;
        let mut remaining = self.0.remaining.lock().unwrap();
        let left = remaining.checked_sub(metadata.len()).ok_or(REPORT_FULL)?;
        validate_tape(|offset, buf| file.read_at(buf, offset))?;
        let path = self.directory()?.join(format!("{ordinal}.tape"));
        if let Err(error) = hirsel_durable_publish::durable_publish_new(&pending.partial, &path) {
            // A directory sync can fail after rename. Account for our file
            // unless it can be removed; never revoke another tape's path.
            if path
                .symlink_metadata()
                .is_ok_and(|m| (m.dev(), m.ino()) == (metadata.dev(), metadata.ino()))
                && fs::remove_file(&path).is_err()
            {
                *remaining = left;
            }
            return Err(format!("keeping the tape: {error}"));
        }
        *remaining = left;
        Ok(path)
    }

    pub(super) fn start(
        &self,
        spec: &mut LaunchSpec,
        plan: Option<&InstancePlan>,
        seed: Option<u64>,
    ) -> Result<Pending, Tape> {
        spec.remove_env("HIRSEL_RECORD");
        spec.remove_env("HIRSEL_DEBUG_TAPE_BYTES");
        let result = (|| {
            if let Some(plan) = plan
                && plan.key(seed).is_none()
            {
                let live = plan.live.as_deref().unwrap_or("live launch");
                return Err(format!("not determined: {live}"));
            }
            let pending = self.stage()?;
            let path = pending.partial.to_str().ok_or("tape path is not UTF-8")?;
            spec.set_env("HIRSEL_RECORD", path);
            spec.set_env("HIRSEL_DEBUG_TAPE_BYTES", &self.0.limit.to_string());
            Ok(pending)
        })();
        result.map_err(Tape::Unrecorded)
    }

    pub(super) fn finish(&self, ordinal: usize, pending: Pending) -> Tape {
        match self.publish(ordinal, pending) {
            Ok(path) => Tape::Kept(path),
            Err(reason) => Tape::Unrecorded(reason),
        }
    }
}

/// Validate every stream and frame, not just the presence of an END block.
fn validate_tape(read: impl Fn(u64, &mut [u8]) -> io::Result<usize>) -> Result<(), String> {
    use hirsel_tape_format::{END, Index};
    let (mut index, _) = Index::open(&read).map_err(|e| format!("invalid tape: {e:?}"))?;
    if !index.is_complete() {
        return Err("the tape has incomplete streams".into());
    }
    let streams: Vec<_> = index.paths().map(|(id, _)| id).collect();
    for id in streams {
        let mut blocks = index.take(id).ok_or("missing tape stream")?;
        let mut decoder = blocks
            .decoder(&read)
            .map_err(|e| format!("invalid tape: {e:?}"))?;
        decoder.physical = true;
        while let Some((flags, payload)) = blocks
            .next(&read)
            .map_err(|e| format!("invalid tape: {e:?}"))?
        {
            decoder
                .block(payload, flags & END != 0)
                .map_err(|e| format!("invalid tape: {e:?}"))?;
        }
    }
    Ok(())
}

#[derive(Debug)]
pub enum Tape {
    Kept(PathBuf),
    Unrecorded(String),
}

impl Tape {
    pub(super) fn report(
        &self,
        repro: &Repro,
        test: &DefPath,
        seed: Option<u64>,
        engine: Option<Engine>,
        json: bool,
        row: &mut serde_json::Value,
    ) {
        match self {
            Tape::Kept(path) => {
                let replay = repro.replay(test, seed, engine, path);
                let release = DebugReport::release(path);
                if !json {
                    println!("  replay: {replay}");
                    println!("  debug: {}", Repro::debug(path));
                    println!("  release reports: {release}");
                }
                row["tape"] = path.display().to_string().into();
                row["replay"] = replay.into();
                row["tape_release"] = release.into();
            }
            Tape::Unrecorded(reason) => {
                if !json {
                    println!("  no tape: {reason}");
                }
                row["tape"] = serde_json::Value::Null;
                row["tape_unrecorded"] = reason.as_str().into();
            }
        }
    }
}

/// Only the report fold can publish a finished recording. Dropping a stage
/// deletes only that recording, including on client disconnect.
#[derive(Debug)]
pub(super) struct Pending {
    partial: PathBuf,
    _staging: tempfile::TempDir,
}

pub(super) fn end(stage: Result<Pending, Tape>, outcome: &TestOutcome) -> Result<Pending, Tape> {
    let pending = stage?;
    let reason = if outcome.timed_out {
        "the run timed out before its tape ended".into()
    } else {
        let stderr = String::from_utf8_lossy(&outcome.output.stderr);
        if let Some(line) = stderr.lines().find(|line| {
            line.starts_with("record: truncated at ") || line.starts_with("record: unavailable: ")
        }) {
            return Err(Tape::Unrecorded(line.to_owned()));
        }
        match fs::metadata(&pending.partial) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => "the run wrote no tape".into(),
            Err(e) => format!("reading the tape: {e}"),
            Ok(_) => return Ok(pending),
        }
    };
    Err(Tape::Unrecorded(reason))
}
