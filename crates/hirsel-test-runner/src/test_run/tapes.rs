//! `hirsel test --debug` (`docs/spec/cli.md`, "Test debugging"): a failing
//! determined run keeps the tape its recording build wrote, under the test
//! cache. A tape is named by its test and seed, so the next pass of that test
//! deletes it even after its source changed; at most [`KEPT`] tapes remain.
use super::failure::Repro;
use super::identity::InstancePlan;
use super::launch::LaunchSpec;
use super::{TestCache, TestOutcome};
use hirsel_core_driver::NativeStop;
use hirsel_core_ids::{ContentHash, DefPath};
use std::fs::{self, DirBuilder};
use std::io;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};

/// The newest failing tapes the test cache keeps.
pub const KEPT: usize = 8;

/// What `--debug` kept of a failing run.
#[derive(Debug)]
pub enum Tape {
    Kept(PathBuf),
    /// Why the run left no tape.
    Unrecorded(String),
}

impl Tape {
    /// Print a failing row's replay and debug lines, or why it has no tape,
    /// and add them to its `--json` row.
    pub(super) fn report(
        &self,
        repro: &Repro,
        test: &DefPath,
        seed: Option<u64>,
        json: bool,
        row: &mut serde_json::Value,
    ) {
        match self {
            Tape::Kept(path) => {
                let replay = repro.replay(test, seed, path);
                if !json {
                    println!("  replay: {replay}");
                    println!("  debug: {}", Repro::debug(path));
                }
                row["tape"] = path.display().to_string().into();
                row["replay"] = replay.into();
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

/// Where a `--debug` run of `test` records its tape, or why it keeps none.
pub(super) fn start(
    cache: Option<&TestCache>,
    test: &DefPath,
    seed: Option<u64>,
    plan: Option<&InstancePlan>,
) -> Result<Pending, Tape> {
    let Some(cache) = cache else {
        return Err(Tape::Unrecorded("the test cache is unavailable".into()));
    };
    if let Some(plan) = plan
        && plan.key(seed).is_none()
    {
        let live = plan.live.as_deref().unwrap_or("live launch");
        return Err(Tape::Unrecorded(format!("not determined: {live}")));
    }
    Pending::begin(cache, test, seed)
        .map_err(|error| Tape::Unrecorded(format!("tape directory: {error}")))
}

/// What a run kept of the tape `start` gave it.
pub(super) fn end(tape: Option<Result<Pending, Tape>>, outcome: &TestOutcome) -> Option<Tape> {
    match tape? {
        Ok(pending) => pending.finish(outcome),
        Err(unrecorded) => (!outcome.passed()).then_some(unrecorded),
    }
}

/// A recording run's tape, until its outcome decides whether to keep it.
#[derive(Debug)]
pub(super) struct Pending {
    partial: PathBuf,
    kept: PathBuf,
    prune: bool,
}

fn directory(cache: &TestCache) -> PathBuf {
    cache.root().join("tapes")
}

fn kept(cache: &TestCache, test: &DefPath, seed: Option<u64>) -> PathBuf {
    let seed = seed.map(u64::to_le_bytes);
    let name = ContentHash::of_parts(
        "hirsel.test-tape.v1",
        [
            test.to_string().as_bytes(),
            seed.as_ref().map_or(&[][..], |bytes| bytes.as_slice()),
        ],
    );
    directory(cache).join(format!("{name}.tape"))
}

impl Pending {
    /// A fresh path for the run to record to; the recording runtime never
    /// overwrites a tape, so each run gets its own.
    pub(super) fn begin(cache: &TestCache, test: &DefPath, seed: Option<u64>) -> io::Result<Self> {
        let directory = directory(cache);
        match DirBuilder::new().mode(0o700).create(&directory) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
        let kept = kept(cache, test, seed);
        let started = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let partial = kept.with_extension(format!("{}.{started}.partial", std::process::id()));
        Ok(Self {
            partial,
            kept,
            prune: !cache.attempt,
        })
    }

    /// Point the run's recording build at this tape.
    pub(super) fn record(&self, spec: &mut LaunchSpec) -> Result<(), NativeStop> {
        let path = self.partial.to_str();
        let path = path.ok_or_else(|| NativeStop::Entry("tape path is not UTF-8".into()))?;
        spec.set_env("HIRSEL_RECORD", path);
        Ok(())
    }

    /// Keep the tape of a failing run; a pass deletes its test's tape.
    pub(super) fn finish(self, outcome: &TestOutcome) -> Option<Tape> {
        let partial = self.partial.exists();
        if outcome.passed() {
            let _ = fs::remove_file(&self.partial);
            let _ = fs::remove_file(&self.kept);
            return None;
        }
        let unrecorded = |reason: &str| {
            let _ = fs::remove_file(&self.partial);
            Some(Tape::Unrecorded(reason.into()))
        };
        if outcome.timed_out {
            return unrecorded("the run timed out before its tape ended");
        }
        if String::from_utf8_lossy(&outcome.output.stderr).contains("record: truncated at ") {
            return unrecorded("the tape was truncated");
        }
        if !partial {
            return unrecorded("the run wrote no tape");
        }
        if let Err(error) = hirsel_durable_publish::durable_publish(&self.partial, &self.kept) {
            return unrecorded(&format!("keeping the tape: {error}"));
        }
        if self.prune {
            prune(self.kept.parent().expect("a tape has a directory"));
        }
        Some(Tape::Kept(self.kept))
    }
}

/// A cached pass of `test` also ends its kept tape.
pub(super) fn forget(cache: Option<&TestCache>, test: &DefPath, seed: Option<u64>) {
    if let Some(cache) = cache {
        let _ = fs::remove_file(kept(cache, test, seed));
    }
}

/// Keep the newest [`KEPT`] tapes.
fn prune(directory: &Path) {
    let Ok(entries) = fs::read_dir(directory) else {
        return;
    };
    let mut tapes = entries
        .filter_map(Result::ok)
        .filter(|entry| entry.path().extension().is_some_and(|ext| ext == "tape"))
        .filter_map(|entry| Some((entry.metadata().ok()?.modified().ok()?, entry.path())))
        .collect::<Vec<_>>();
    tapes.sort_by(|a, b| b.cmp(a));
    for (_, path) in tapes.into_iter().skip(KEPT) {
        let _ = fs::remove_file(path);
    }
}
