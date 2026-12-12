//! Opt-in monotonic cold-wake phase timeline and Store-open replay counters.
//!
//! Strictly gated behind `--hirsel-wake-phases` / `HIRSEL_WAKE_PHASES`: when
//! disabled, every call is one relaxed atomic load (`false`) with zero
//! allocations, syscalls, clock reads, or behavior changes.
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fmt::Write as _;
use std::io::Write as _;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};

/// Environment variable that enables wake-phase emission and optionally names
/// an append-only output file path (`1`/`true`/`stderr` writes to stderr).
pub const ENV: &str = "HIRSEL_WAKE_PHASES";
/// CLI/runtime flag that enables wake-phase emission.
pub const FLAG: &str = "--hirsel-wake-phases";

/// Telemetry diagnostic name base reserved outside real OTLP name registries
/// (bit 31 clear so `FAILED` is never set; >2e9 above registered names).
pub const DIAG_NAME_BASE: u32 = 0x7FFF_0000;
/// Diagnostic `telemetry.emit` carrying one little-endian `u64` phase code.
pub const DIAG_WAKE_PHASE: u32 = 0x7FFF_0001;
/// Diagnostic `telemetry.emit` carrying `(segments_replayed, frames_replayed, sweep_entries)`.
pub const DIAG_STORE_OPEN: u32 = 0x7FFF_0002;

pub const PHASE_CODE_STORE_OPEN_START: u64 = 1;
pub const PHASE_CODE_STORE_MANIFEST_DECODED: u64 = 2;
pub const PHASE_CODE_STORE_JOURNAL_REPLAY_DONE: u64 = 3;
pub const PHASE_CODE_FRONT_REGISTERED: u64 = 4;
pub const PHASE_CODE_FIRST_DISPATCH: u64 = 5;
pub const PHASE_CODE_STORE_OPEN_DONE: u64 = 6;
pub const PHASE_CODE_HEAD_PREPARED: u64 = 7;
pub const PHASE_CODE_OPEN_READY: u64 = 8;

static ENABLED: AtomicBool = AtomicBool::new(false);
static SINK_PATH: OnceLock<Mutex<Option<PathBuf>>> = OnceLock::new();
static STATE: OnceLock<Mutex<TimelineState>> = OnceLock::new();

#[derive(Clone)]
struct Identity {
    mode: &'static str,
    group: String,
    generation: u64,
    store_id: Option<(u64, u64)>,
}

impl Default for Identity {
    fn default() -> Self {
        Self {
            mode: "dedicated",
            group: String::from("-"),
            generation: 0,
            store_id: None,
        }
    }
}

#[derive(Clone)]
enum Event {
    Phase {
        ts_ns: u64,
        phase: &'static str,
    },
    StoreOpen {
        ts_ns: u64,
        segments_replayed: u64,
        frames_replayed: u64,
        sweep_entries: u64,
    },
}

#[derive(Default)]
struct Timeline {
    identity: Identity,
    events: Vec<Event>,
    flushed: bool,
}

#[derive(Default)]
struct TimelineState {
    process_identity: Identity,
    timelines: BTreeMap<usize, Timeline>,
}

fn sink_cell() -> &'static Mutex<Option<PathBuf>> {
    SINK_PATH.get_or_init(|| Mutex::new(None))
}

fn state_cell() -> &'static Mutex<TimelineState> {
    STATE.get_or_init(|| Mutex::new(TimelineState::default()))
}

fn parse_env_sink(value: &std::ffi::OsStr) -> Option<Option<PathBuf>> {
    if value.is_empty() || value == "0" || value == "false" || value == "off" {
        return None;
    }
    if value == "1" || value == "true" || value == "stderr" {
        return Some(None);
    }
    Some(Some(PathBuf::from(value)))
}

/// Fast check: one relaxed atomic load when instrumentation is disabled.
#[inline(always)]
pub fn enabled() -> bool {
    ENABLED.load(Ordering::Relaxed)
}

/// Monotonic timestamp in nanoseconds (`CLOCK_MONOTONIC`, matching `perf -k mono`
/// and Python `time.monotonic_ns()`).
#[inline]
pub fn now_ns() -> u64 {
    crate::tasks::clock::monotonic_ns()
}

/// Enable wake-phase instrumentation from `HIRSEL_WAKE_PHASES`, if set.
#[cold]
#[inline(never)]
pub fn enable_from_env() {
    if let Some(value) = std::env::var_os(ENV)
        && let Some(path) = parse_env_sink(&value)
    {
        enable(path);
    }
}

/// Enable wake-phase instrumentation, optionally directing output to `path`.
#[cold]
#[inline(never)]
pub fn enable(path: Option<PathBuf>) {
    let resolved = path.or_else(|| {
        std::env::var_os(ENV)
            .and_then(|value| parse_env_sink(&value))
            .flatten()
    });
    if let Some(target) = resolved {
        let mut guard = sink_cell()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if guard.is_none() {
            *guard = Some(target);
        }
    }
    ENABLED.store(true, Ordering::Release);
}

/// Value to propagate in `HIRSEL_WAKE_PHASES` to child processes when enabled.
#[cold]
#[inline(never)]
pub fn sink_env_value() -> Option<OsString> {
    if !enabled() {
        return None;
    }
    let guard = sink_cell()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    Some(match guard.as_ref() {
        Some(path) => path.as_os_str().to_owned(),
        None => OsString::from("1"),
    })
}

fn current_exec_key() -> usize {
    crate::run_stop::current_execution().map_or(0, |exec| std::ptr::from_ref(exec) as usize)
}

/// Set the process-level identity used for dedicated Place timelines and any
/// events captured before the root `Execution` was bound.
#[cold]
#[inline(never)]
pub fn set_process_identity(
    mode: &'static str,
    group: Option<&str>,
    generation: u64,
    store_id: Option<(u64, u64)>,
) {
    if !enabled() {
        return;
    }
    let mut state = state_cell()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let id = Identity {
        mode,
        group: group.unwrap_or("-").to_owned(),
        generation,
        store_id,
    };
    state.process_identity = id.clone();
    if let Some(tl) = state.timelines.get_mut(&0) {
        tl.identity = id;
    }
}

/// Cold-start milestones are local to the order until publication gives us
/// the execution key. A refused order drops its marks instead of seeding the
/// next actor on the same thread.
pub struct PackedStart {
    phases: Vec<(&'static str, u64)>,
}

impl PackedStart {
    #[inline]
    pub fn begin() -> Option<Self> {
        enabled().then(|| Self {
            phases: vec![("child_start", now_ns())],
        })
    }

    #[cold]
    pub fn adopted(&mut self, live: bool) {
        let ts = now_ns();
        let directory = if live {
            "directory_hit"
        } else {
            "directory_built"
        };
        self.phases.extend([("pool_adopted", ts), (directory, ts)]);
    }

    #[cold]
    pub fn staging(&mut self) {
        self.phases.push(("slot_stage_start", now_ns()));
    }

    #[cold]
    pub fn publishing(&mut self) {
        self.phases.push(("slot_publish_start", now_ns()));
    }

    #[cold]
    pub fn published(
        mut self,
        exec_key: usize,
        group: &str,
        generation: u64,
        store_id: Option<(u64, u64)>,
    ) {
        let ts = now_ns();
        self.phases
            .extend([("slot_published", ts), ("image_slot_selected", ts)]);
        register_execution(
            exec_key,
            "packed",
            group,
            generation,
            store_id,
            &self.phases,
        );
    }
}

/// Register a per-Execution timeline (used by `pack_host` for packed Places)
/// seeded with monotonic phases captured before `Execution` construction.
#[cold]
#[inline(never)]
pub fn register_execution(
    exec_key: usize,
    mode: &'static str,
    group: &str,
    generation: u64,
    store_id: Option<(u64, u64)>,
    initial_phases: &[(&'static str, u64)],
) {
    if !enabled() {
        return;
    }
    let mut state = state_cell()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let tl = Timeline {
        identity: Identity {
            mode,
            group: group.to_owned(),
            generation,
            store_id,
        },
        events: initial_phases
            .iter()
            .map(|&(phase, ts_ns)| Event::Phase { ts_ns, phase })
            .collect(),
        flushed: false,
    };
    state.timelines.insert(exec_key, tl);
}

#[expect(clippy::expect_used, reason = "the timeline was inserted above")]
fn timeline_for<'a>(state: &'a mut TimelineState, key: usize) -> &'a mut Timeline {
    if !state.timelines.contains_key(&key) {
        // Dedicated child: adopt pre-execution events (`child_start`, `pool_adopted`,
        // `image_slot_selected`) collected under key 0 when the root Execution starts.
        let seeded = if key != 0 {
            state.timelines.remove(&0)
        } else {
            None
        };
        let tl = match seeded {
            Some(mut pre) => {
                pre.identity = state.process_identity.clone();
                pre
            }
            None => Timeline {
                identity: state.process_identity.clone(),
                events: Vec::new(),
                flushed: false,
            },
        };
        state.timelines.insert(key, tl);
    }
    state.timelines.get_mut(&key).expect("inserted above")
}

/// Record a monotonic phase timestamp on `exec_key` (or the current execution).
#[cold]
#[inline(never)]
pub fn record_phase(exec_key: Option<usize>, phase: &'static str) {
    if !enabled() {
        return;
    }
    record_phase_at(exec_key, phase, now_ns());
}

/// Record a phase with a pre-captured monotonic timestamp.
#[cold]
#[inline(never)]
pub fn record_phase_at(exec_key: Option<usize>, phase: &'static str, ts_ns: u64) {
    if !enabled() {
        return;
    }
    let key = exec_key.unwrap_or_else(current_exec_key);
    let mut state = state_cell()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let tl = timeline_for(&mut state, key);
    if !tl.flushed {
        tl.events.push(Event::Phase { ts_ns, phase });
    }
}

/// Return true only to the caller that recorded this phase first on the execution.
#[cold]
#[inline(never)]
pub fn record_phase_once(exec_key: Option<usize>, phase: &'static str) -> bool {
    if !enabled() {
        return false;
    }
    let ts_ns = now_ns();
    let key = exec_key.unwrap_or_else(current_exec_key);
    let mut state = state_cell()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let tl = timeline_for(&mut state, key);
    if tl.flushed {
        return false;
    }
    let seen = tl
        .events
        .iter()
        .any(|event| matches!(event, Event::Phase { phase: p, .. } if *p == phase));
    if !seen {
        tl.events.push(Event::Phase { ts_ns, phase });
    }
    !seen
}

/// Decode diagnostic `telemetry.emit` payloads from `store` and `runner`.
#[cold]
#[inline(never)]
pub fn handle_diag(name: u32, body: &[u8]) {
    if !enabled() {
        return;
    }
    let ts_ns = now_ns();
    let key = current_exec_key();
    let flush_buf = {
        let mut state = state_cell()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let tl = timeline_for(&mut state, key);
        if tl.flushed {
            return;
        }
        match name {
            DIAG_WAKE_PHASE if body.len() >= 8 => {
                #[expect(clippy::unwrap_used, reason = "the guard checked the body length")]
                let code = u64::from_le_bytes(body[..8].try_into().unwrap());
                let phase = match code {
                    PHASE_CODE_STORE_OPEN_START => "store_open_start",
                    PHASE_CODE_STORE_MANIFEST_DECODED => "store_manifest_decoded",
                    PHASE_CODE_STORE_JOURNAL_REPLAY_DONE => "store_journal_replay_done",
                    PHASE_CODE_STORE_OPEN_DONE => "store_open_done",
                    PHASE_CODE_HEAD_PREPARED => "runner_head_prepared",
                    PHASE_CODE_OPEN_READY => "runner_open_ready",
                    PHASE_CODE_FRONT_REGISTERED => "front_registered",
                    PHASE_CODE_FIRST_DISPATCH => "first_dispatch",
                    _ => return,
                };
                let seen = tl
                    .events
                    .iter()
                    .any(|event| matches!(event, Event::Phase { phase: p, .. } if *p == phase));
                if !seen {
                    tl.events.push(Event::Phase { ts_ns, phase });
                }
                if code == PHASE_CODE_FIRST_DISPATCH {
                    tl.flushed = true;
                    Some(format_timeline(tl))
                } else {
                    None
                }
            }
            DIAG_STORE_OPEN if body.len() >= 24 => {
                #[expect(clippy::unwrap_used, reason = "the guard checked the body length")]
                let segments_replayed = u64::from_le_bytes(body[0..8].try_into().unwrap());
                #[expect(clippy::unwrap_used, reason = "the guard checked the body length")]
                let frames_replayed = u64::from_le_bytes(body[8..16].try_into().unwrap());
                #[expect(clippy::unwrap_used, reason = "the guard checked the body length")]
                let sweep_entries = u64::from_le_bytes(body[16..24].try_into().unwrap());
                tl.events.push(Event::StoreOpen {
                    ts_ns,
                    segments_replayed,
                    frames_replayed,
                    sweep_entries,
                });
                None
            }
            _ => None,
        }
    };
    if let Some(buf) = flush_buf {
        write_lines(&buf);
    }
}

/// Emit a single immediate line (used for launcher-side milestones outside a Place).
#[cold]
#[inline(never)]
pub fn emit_direct(
    mode: &str,
    group: &str,
    generation: u64,
    store_id: Option<(u64, u64)>,
    phase: &str,
    ts_ns: u64,
) {
    if !enabled() {
        return;
    }
    let pid = std::process::id();
    let mut out = String::with_capacity(128);
    let _ = write!(
        out,
        "hirsel-wake-phase ts_ns={ts_ns} pid={pid} mode={mode} group={group} gen={generation} store="
    );
    write_store(&mut out, store_id);
    let _ = writeln!(out, " phase={phase}");
    write_lines(&out);
}

/// Flush any buffered lines for `exec_key`, optionally removing its entry.
#[cold]
#[inline(never)]
pub fn flush_execution(exec_key: Option<usize>, remove: bool) {
    if !enabled() {
        return;
    }
    let key = exec_key.unwrap_or_else(current_exec_key);
    let buf = {
        let mut state = state_cell()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let entry = if remove {
            state.timelines.remove(&key)
        } else {
            state.timelines.get_mut(&key).map(|tl| {
                let flushed = tl.flushed;
                tl.flushed = true;
                Timeline {
                    identity: tl.identity.clone(),
                    events: if flushed {
                        Vec::new()
                    } else {
                        std::mem::take(&mut tl.events)
                    },
                    flushed,
                }
            })
        };
        entry
            .filter(|tl| !tl.flushed && !tl.events.is_empty())
            .map(|tl| format_timeline(&tl))
    };
    if let Some(buf) = buf {
        write_lines(&buf);
    }
}

/// Flush all remaining buffered timelines at process/pool exit.
#[cold]
#[inline(never)]
pub fn flush_all() {
    if !enabled() {
        return;
    }
    let buf = {
        let mut state = state_cell()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut out = String::new();
        for tl in state.timelines.values_mut() {
            if !tl.flushed && !tl.events.is_empty() {
                tl.flushed = true;
                out.push_str(&format_timeline(tl));
            }
        }
        state.timelines.clear();
        out
    };
    if !buf.is_empty() {
        write_lines(&buf);
    }
}

fn write_store(out: &mut String, store_id: Option<(u64, u64)>) {
    match store_id {
        Some((hi, lo)) => {
            let _ = write!(out, "{hi:016x}{lo:016x}");
        }
        None => out.push('-'),
    }
}

fn format_timeline(tl: &Timeline) -> String {
    let pid = std::process::id();
    let mut out = String::with_capacity(tl.events.len() * 128);
    for event in &tl.events {
        match *event {
            Event::Phase { ts_ns, phase } => {
                let _ = write!(
                    out,
                    "hirsel-wake-phase ts_ns={ts_ns} pid={pid} mode={} group={} gen={} store=",
                    tl.identity.mode, tl.identity.group, tl.identity.generation
                );
                write_store(&mut out, tl.identity.store_id);
                let _ = writeln!(out, " phase={phase}");
            }
            Event::StoreOpen {
                ts_ns,
                segments_replayed,
                frames_replayed,
                sweep_entries,
            } => {
                let _ = write!(
                    out,
                    "hirsel-store-open ts_ns={ts_ns} pid={pid} mode={} group={} gen={} store=",
                    tl.identity.mode, tl.identity.group, tl.identity.generation
                );
                write_store(&mut out, tl.identity.store_id);
                let _ = writeln!(
                    out,
                    " segments_replayed={segments_replayed} frames_replayed={frames_replayed} sweep_entries={sweep_entries}"
                );
            }
        }
    }
    out
}

fn write_lines(buf: &str) {
    if buf.is_empty() {
        return;
    }
    let target = sink_cell()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    match target {
        Some(path) => {
            if let Ok(mut file) = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(path)
            {
                let _ = file.write_all(buf.as_bytes());
            }
        }
        None => {
            let _ = std::io::stderr().write_all(buf.as_bytes());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_env_sink_classifies_disabled_stderr_and_path() {
        assert_eq!(parse_env_sink(std::ffi::OsStr::new("")), None);
        assert_eq!(parse_env_sink(std::ffi::OsStr::new("0")), None);
        assert_eq!(parse_env_sink(std::ffi::OsStr::new("false")), None);
        assert_eq!(parse_env_sink(std::ffi::OsStr::new("off")), None);
        assert_eq!(parse_env_sink(std::ffi::OsStr::new("1")), Some(None));
        assert_eq!(parse_env_sink(std::ffi::OsStr::new("true")), Some(None));
        assert_eq!(parse_env_sink(std::ffi::OsStr::new("stderr")), Some(None));
        assert_eq!(
            parse_env_sink(std::ffi::OsStr::new("/dev/shm/wake.log")),
            Some(Some(PathBuf::from("/dev/shm/wake.log")))
        );
    }

    #[test]
    fn packed_start_keeps_interleaved_generations_separate() {
        // Enabling is process-wide. Exercise the real sink in a private child.
        const CHILD: &str = "HIRSEL_TEST_PACKED_WAKE";
        if std::env::var_os(CHILD).is_some() {
            assert!(PackedStart::begin().is_none());
            enable_from_env();
            let mut first = PackedStart::begin().unwrap();
            let mut second = PackedStart::begin().unwrap();
            first.adopted(false);
            second.adopted(true);
            first.staging();
            second.staging();
            second.publishing();
            second.published(2, "second", 9, None);
            first.publishing();
            first.published(1, "first", 3, Some((1, 2)));
            for key in [2, 1] {
                assert!(record_phase_once(Some(key), "first_sync_begin"));
                assert!(!record_phase_once(Some(key), "first_sync_begin"));
                record_phase(Some(key), "first_sync_end");
            }
            flush_execution(Some(1), true);
            flush_execution(Some(2), true);
            return;
        }
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "wake_phases::tests::packed_start_keeps_interleaved_generations_separate",
                "--nocapture",
            ])
            .env(CHILD, "1")
            .env(ENV, "stderr")
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        let stderr = String::from_utf8(output.stderr).unwrap();
        for (identity, directory) in [
            (
                "group=first gen=3 store=00000000000000010000000000000002",
                "directory_built",
            ),
            ("group=second gen=9 store=-", "directory_hit"),
        ] {
            let mut prior = 0;
            let mut phases = Vec::new();
            for line in stderr.lines().filter(|line| line.contains(identity)) {
                let ts = line
                    .split_once("ts_ns=")
                    .unwrap()
                    .1
                    .split_once(' ')
                    .unwrap()
                    .0
                    .parse::<u64>()
                    .unwrap();
                assert!(ts >= prior);
                prior = ts;
                phases.push(line.split_once("phase=").unwrap().1);
            }
            assert_eq!(
                phases,
                [
                    "child_start",
                    "pool_adopted",
                    directory,
                    "slot_stage_start",
                    "slot_publish_start",
                    "slot_published",
                    "image_slot_selected",
                    "first_sync_begin",
                    "first_sync_end",
                ]
            );
        }
    }

    #[test]
    fn format_timeline_emits_monotonic_phases_and_store_open_counters() {
        let tl = Timeline {
            identity: Identity {
                mode: "packed",
                group: "place-00".into(),
                generation: 2,
                store_id: Some((0x0123_4567_89ab_cdef, 0xfedc_ba98_7654_3210)),
            },
            events: vec![
                Event::Phase {
                    ts_ns: 1000,
                    phase: "child_start",
                },
                Event::Phase {
                    ts_ns: 2000,
                    phase: "store_manifest_decoded",
                },
                Event::StoreOpen {
                    ts_ns: 2500,
                    segments_replayed: 1,
                    frames_replayed: 3,
                    sweep_entries: 4,
                },
                Event::Phase {
                    ts_ns: 3000,
                    phase: "first_dispatch",
                },
            ],
            flushed: false,
        };
        let rendered = format_timeline(&tl);
        let lines: Vec<&str> = rendered.lines().collect();
        assert_eq!(lines.len(), 4);
        assert!(
            lines[0].starts_with("hirsel-wake-phase ts_ns=1000 ")
                && lines[0].ends_with(
                    " mode=packed group=place-00 gen=2 store=0123456789abcdeffedcba9876543210 phase=child_start"
                )
        );
        assert!(
            lines[2].starts_with("hirsel-store-open ts_ns=2500 ")
                && lines[2].ends_with(
                    " mode=packed group=place-00 gen=2 store=0123456789abcdeffedcba9876543210 segments_replayed=1 frames_replayed=3 sweep_entries=4"
                )
        );
        assert!(lines[3].ends_with(" phase=first_dispatch"));
    }
}
