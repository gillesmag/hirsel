use super::super::{fallback_sources, sources};
use super::{DeskPhase, IO_WAIT, State, at_socket, edit, eval_control, socket_path};
use crate::eval::{EvalDiagnostic, EvalReceipt, EvalReplaySpec, EvalWireRequest, OverlayDiffEntry};
use crate::request::launch::dev::calls::{CallRecord, format_call_line, read_persisted_calls};
use hirsel_cli_launcher::operator_cli::wait::Wait;
use hirsel_cli_output::Failure;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    fs,
    io::{self, Read, Write},
    os::unix::net::UnixStream,
    path::Path,
    sync::atomic::{AtomicUsize, Ordering},
    thread,
    time::{Duration, Instant},
};

pub(super) const CALLS_CMD: &[u8] = b"calls";
pub(super) const REPLAY_PREFIX: &[u8] = b"replay ";
const MAX_CONCURRENT_REPLAY: usize = 8;
const REPLAY_IO_WAIT: Duration = Duration::from_secs(90);
// A source edit restarts the dev Place; its desk answers busy or absent until it serves again.
const DESK_SETTLE: Duration = Duration::from_secs(60);

static ACTIVE_REPLAYS: AtomicUsize = AtomicUsize::new(0);

struct ActiveGuard;
impl Drop for ActiveGuard {
    fn drop(&mut self) {
        ACTIVE_REPLAYS.fetch_sub(1, Ordering::Relaxed);
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct ReplayWireRequest {
    selector: String,
    project: String,
    latest: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum ReplayMode {
    Exact,
    Latest,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct ReplayWireReply {
    pub(crate) exit_code: i32,
    pub(crate) seq: u64,
    pub(crate) entry_path: String,
    pub(crate) entry_kind: String,
    pub(crate) mode: ReplayMode,
    pub(crate) requested_head: Option<u64>,
    pub(crate) effective_head: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) old_outcome: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) new_value: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) new_json: Option<Value>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) diff: Vec<OverlayDiffEntry>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) refused: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) diagnostics: Vec<EvalDiagnostic>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) causes: Vec<String>,
    pub(crate) receipt: EvalReceipt,
}

fn empty_receipt(status: &str) -> EvalReceipt {
    EvalReceipt {
        status: status.to_owned(),
        cap: None,
        steps: 0,
        peak_bytes: 0,
        rows_read: 0,
        bytes_read: 0,
        exchanges: 0,
        check_ms: 0.0,
        eval_ms: 0.0,
        warm: false,
        notes: Vec::new(),
    }
}

fn refused_reply(
    mode: ReplayMode,
    record: Option<&CallRecord>,
    old_outcome: Option<Value>,
    reason: String,
) -> ReplayWireReply {
    ReplayWireReply {
        exit_code: 1,
        seq: record.map_or(0, |r| r.seq),
        entry_path: record.map(|r| r.entry_path.clone()).unwrap_or_default(),
        entry_kind: record.map(|r| r.entry_kind.clone()).unwrap_or_default(),
        mode,
        requested_head: record.and_then(|r| r.pre_call_version),
        effective_head: None,
        old_outcome,
        new_value: None,
        new_json: None,
        diff: Vec::new(),
        refused: Some(reason),
        diagnostics: Vec::new(),
        causes: Vec::new(),
        receipt: empty_receipt("refused"),
    }
}

pub(super) fn serve_calls(mut peer: UnixStream, state: &State) -> io::Result<()> {
    let calls: Vec<CallRecord> = state
        .calls
        .as_ref()
        .map(|ring| ring.lock().unwrap().list())
        .unwrap_or_default();
    let reply = json!({ "calls": calls });
    serde_json::to_writer(&mut peer, &reply)?;
    Ok(())
}

pub(super) fn spawn_serve_replay(
    mut peer: UnixStream,
    state: State,
    body: Vec<u8>,
) -> io::Result<()> {
    let prev = ACTIVE_REPLAYS.fetch_add(1, Ordering::Relaxed);
    if prev >= MAX_CONCURRENT_REPLAY {
        ACTIVE_REPLAYS.fetch_sub(1, Ordering::Relaxed);
        let reply = refused_reply(
            ReplayMode::Exact,
            None,
            None,
            "too many concurrent dev replay requests".into(),
        );
        let _ = serde_json::to_writer(&mut peer, &reply);
        return Ok(());
    }
    thread::Builder::new().spawn(move || {
        let _guard = ActiveGuard;
        let _ = serve_replay(peer, &state, &body);
    })?;
    Ok(())
}

fn serve_replay(mut peer: UnixStream, state: &State, body: &[u8]) -> io::Result<()> {
    hirsel_host_tools::socket_option(peer.set_write_timeout(Some(REPLAY_IO_WAIT)))?;
    let req: ReplayWireRequest = match serde_json::from_slice(body) {
        Ok(req) => req,
        Err(error) => {
            let reply = refused_reply(
                ReplayMode::Exact,
                None,
                None,
                format!("malformed dev replay request: {error}"),
            );
            serde_json::to_writer(&mut peer, &reply)?;
            return Ok(());
        }
    };
    let reply = execute_replay(state, &req);
    serde_json::to_writer(&mut peer, &reply)?;
    Ok(())
}

fn execute_replay(state: &State, req: &ReplayWireRequest) -> ReplayWireReply {
    let mode = if req.latest {
        ReplayMode::Latest
    } else {
        ReplayMode::Exact
    };
    let Some(ring) = &state.calls else {
        return refused_reply(
            mode,
            None,
            None,
            "call ring is not enabled on this dev session".into(),
        );
    };
    let record = match ring.lock().unwrap().get(&req.selector) {
        Ok(rec) => rec,
        Err(why) => return refused_reply(mode, None, None, why),
    };
    let old_outcome = record
        .outcome_json
        .clone()
        .or_else(|| Some(Value::String(record.outcome_tag.clone())));
    if !matches!(record.entry_kind.as_str(), "Query" | "Transact" | "Compute") {
        let why = format!(
            "{} entries require a recorded run and hirsel tape replay",
            record.entry_kind
        );
        return refused_reply(mode, Some(&record), old_outcome, why);
    }
    let reads_store = record.entry_kind != "Compute";
    let at_selector = match (mode, record.pre_call_version) {
        (ReplayMode::Latest, _) => None,
        (ReplayMode::Exact, _) if !reads_store => None,
        (ReplayMode::Exact, Some(head)) => Some(format!("version:0,{head}")),
        (ReplayMode::Exact, None) => {
            let why = "exact replay unavailable: the call has no recorded pre-call head; \
                       rerun with --latest to replay against the latest head"
                .to_owned();
            return refused_reply(mode, Some(&record), old_outcome, why);
        }
    };

    let spec = EvalReplaySpec {
        entry_path: record.entry_path.clone(),
        entry_kind: record.entry_kind.clone(),
        args_hex: record.args_hex.clone(),
        caller_issuer: record.caller_issuer,
        caller_subject_hex: record.caller_subject_hex.clone(),
    };
    let eval_req = EvalWireRequest {
        source: String::new(),
        is_module: false,
        in_package: Some(req.project.clone()),
        dev_dir: reads_store.then(|| req.project.clone()),
        at_selector,
        what_if: record.entry_kind == "Transact",
        replay: Some(spec),
        ..EvalWireRequest::default()
    };

    let settle = Instant::now() + DESK_SETTLE;
    let eval_reply = loop {
        let generation = state.desk_generation();
        let reply = eval_control::eval_on_worker(state, eval_req.clone());
        let Some(miss) = reply.diagnostics.iter().find_map(desk_transient) else {
            break reply;
        };
        if !await_desk(state, generation, miss, settle) {
            break reply;
        }
    };
    if mode == ReplayMode::Exact
        && let Some(why) = eval_reply
            .diagnostics
            .iter()
            .find_map(|d| exact_head_gone(d, record.pre_call_version))
    {
        return refused_reply(mode, Some(&record), old_outcome, why);
    }

    ReplayWireReply {
        exit_code: eval_reply.exit_code,
        seq: record.seq,
        entry_path: record.entry_path,
        entry_kind: record.entry_kind,
        mode,
        requested_head: record.pre_call_version,
        effective_head: eval_reply.desk_head,
        old_outcome,
        new_value: eval_reply.value,
        new_json: eval_reply.json,
        diff: eval_reply.diff,
        refused: None,
        diagnostics: eval_reply.diagnostics,
        causes: eval_reply.causes,
        receipt: eval_reply.receipt,
    }
}

#[derive(Clone, Copy)]
enum DeskMiss {
    Slow,
    Absent,
}

fn desk_transient(d: &EvalDiagnostic) -> Option<DeskMiss> {
    if d.rule != "DESK" {
        return None;
    }
    if d.message.starts_with("temporarily unavailable") || d.message.starts_with("refused: Busy:") {
        Some(DeskMiss::Slow)
    } else if d.message == "refused: Conflict: no serving Place in dev session"
        || d.message == "refused: Conflict: dev Place stopped"
    {
        Some(DeskMiss::Absent)
    } else {
        None
    }
}

fn await_desk(state: &State, failed_on: u64, miss: DeskMiss, settle: Instant) -> bool {
    loop {
        if Instant::now() >= settle {
            return false;
        }
        match state.desk_phase(failed_on) {
            DeskPhase::Replaced => return true,
            DeskPhase::Unchanged => return matches!(miss, DeskMiss::Slow),
            DeskPhase::Stopped => return false,
            DeskPhase::Restarting => thread::sleep(Duration::from_millis(50)),
        }
    }
}

fn exact_head_gone(d: &EvalDiagnostic, requested: Option<u64>) -> Option<String> {
    let gone = d.rule == "DESK"
        && ["BelowFloor", "VersionAbsent", "SnapshotExpired"]
            .iter()
            .any(|reason| d.message.contains(reason));
    let head = requested.map_or_else(|| "?".to_owned(), |v| v.to_string());
    gone.then(|| {
        format!(
            "exact replay unavailable: pre-call head v{head} is no longer in the dev timeline ({}); \
             rerun with --latest to replay against the latest head",
            d.message
        )
    })
}

fn exchange_socket(
    project: &Path,
    payload: &[u8],
    read_wait: Duration,
) -> Result<Option<Vec<u8>>, String> {
    let socket = socket_path(project).map_err(|e| e.to_string())?;
    let mut stream = match at_socket(&socket, |p| UnixStream::connect(p)) {
        Ok(stream) => stream,
        Err(e)
            if matches!(
                e.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
            ) =>
        {
            return Ok(None);
        }
        Err(e) => return Err(e.to_string()),
    };
    let peer = hirsel_host_tools::peer_uid(&stream).map_err(|e| e.to_string())?;
    if peer != crate::operator::operator_uid() {
        return Err("dev socket has a different peer UID".into());
    }
    hirsel_host_tools::socket_option(stream.set_read_timeout(Some(read_wait)))
        .map_err(|e| e.to_string())?;
    hirsel_host_tools::socket_option(stream.set_write_timeout(Some(IO_WAIT)))
        .map_err(|e| e.to_string())?;
    stream.write_all(payload).map_err(|e| e.to_string())?;
    stream
        .shutdown(std::net::Shutdown::Write)
        .map_err(|e| e.to_string())?;
    let mut response = Vec::new();
    let max_reply = (crate::operator::MAX_FRAME as u64).max(4 << 20);
    stream
        .take(max_reply)
        .read_to_end(&mut response)
        .map_err(|e| e.to_string())?;
    Ok(Some(response))
}

pub(super) fn run_calls(directory: Option<&str>, machine: bool) -> i32 {
    let project = match fs::canonicalize(directory.unwrap_or(".")) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("hirsel dev calls: invalid directory: {e}");
            return 1;
        }
    };
    let calls = match exchange_socket(&project, CALLS_CMD, IO_WAIT) {
        Ok(Some(bytes)) if !bytes.is_empty() => match serde_json::from_slice::<Value>(&bytes) {
            Ok(val) => {
                serde_json::from_value::<Vec<CallRecord>>(val["calls"].clone()).unwrap_or_default()
            }
            Err(e) => {
                eprintln!("hirsel dev calls: malformed reply: {e}");
                return 1;
            }
        },
        Ok(_) => match read_persisted_calls(&project) {
            Ok(Some(list)) => list,
            Ok(None) => {
                eprintln!(
                    "hirsel dev calls: no live dev session or recorded calls for {}",
                    project.display()
                );
                return 75;
            }
            Err(e) => {
                eprintln!("hirsel dev calls: could not read calls.ring: {e}");
                return 1;
            }
        },
        Err(why) => {
            eprintln!("hirsel dev calls: {why}");
            return 1;
        }
    };

    if machine {
        println!(
            "{}",
            serde_json::to_string(&json!({ "calls": calls })).expect("calls JSON serializes")
        );
    } else if calls.is_empty() {
        println!("(no calls recorded yet)");
    } else {
        for rec in &calls {
            println!("{}", format_call_line(rec));
        }
    }
    0
}

fn send_replay(project: &Path, selector: &str, latest: bool) -> Result<ReplayWireReply, String> {
    let req = ReplayWireRequest {
        selector: selector.to_owned(),
        project: project.to_string_lossy().into_owned(),
        latest,
    };
    let mut payload = Vec::from(REPLAY_PREFIX);
    serde_json::to_writer(&mut payload, &req).map_err(|e| e.to_string())?;
    let Some(bytes) = exchange_socket(project, &payload, REPLAY_IO_WAIT)? else {
        return Err(format!(
            "no live hirsel dev session for {}",
            project.display()
        ));
    };
    if bytes.is_empty() {
        return Err("dev session closed the replay connection".into());
    }
    serde_json::from_slice(&bytes).map_err(|e| format!("malformed dev replay reply: {e}"))
}

fn render_replay(reply: &ReplayWireReply, machine: bool) -> io::Result<()> {
    let mut out = hirsel_guard::output::stdout().lock();
    if machine {
        serde_json::to_writer(&mut out, reply)?;
        out.write_all(b"\n")?;
        return out.flush();
    }
    if let Some(reason) = &reply.refused {
        writeln!(out, "refused: {reason}")?;
        return out.flush();
    }
    let head = |v: Option<u64>| v.map_or_else(|| "-".to_owned(), |v| format!("v{v}"));
    let mode = match reply.mode {
        ReplayMode::Exact => "exact",
        ReplayMode::Latest => "latest",
    };
    let heads = format!(
        "requested {} effective {} ({mode})",
        head(reply.requested_head),
        head(reply.effective_head)
    );
    if !reply.diagnostics.is_empty() {
        writeln!(out, "replay #{} {} {heads}", reply.seq, reply.entry_path)?;
        for d in &reply.diagnostics {
            writeln!(out, "error[{}]: {}", d.rule, d.message)?;
        }
        return out.flush();
    }
    let old = reply
        .old_outcome
        .as_ref()
        .map(|v| serde_json::to_string(v).unwrap_or_default())
        .unwrap_or_else(|| "?".into());
    let new = reply.new_value.as_deref().unwrap_or("<none>");
    writeln!(
        out,
        "replay #{} {} {heads} : {} -> {}",
        reply.seq, reply.entry_path, old, new
    )?;
    for entry in &reply.diff {
        match entry.kind.as_str() {
            "added" => writeln!(
                out,
                "  + {} {} {}",
                entry.collection,
                entry.key_hex,
                entry.after_hex.as_deref().unwrap_or("")
            )?,
            "changed" => writeln!(
                out,
                "  ~ {} {} {} -> {}",
                entry.collection,
                entry.key_hex,
                entry.before_hex.as_deref().unwrap_or(""),
                entry.after_hex.as_deref().unwrap_or("")
            )?,
            "removed" => writeln!(
                out,
                "  - {} {} {}",
                entry.collection,
                entry.key_hex,
                entry.before_hex.as_deref().unwrap_or("")
            )?,
            _ => {}
        }
    }
    out.flush()
}

pub(super) fn run_replay(
    selector: Option<&str>,
    directory: Option<&str>,
    latest: bool,
    watch: bool,
    machine: bool,
) -> i32 {
    let Some(selector) = selector else {
        eprintln!("hirsel dev replay: requires SEQ or `last`");
        return 2;
    };
    let project = match fs::canonicalize(directory.unwrap_or(".")) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("hirsel dev replay: invalid directory: {e}");
            return 1;
        }
    };

    // Arm the file watcher and baseline edit stamp BEFORE emitting line 1 so
    // an immediate edit triggered by observing line 1 is never missed.
    let mut watch_state = if watch {
        let wait = match Wait::start(None) {
            Ok(w) => w,
            Err(Failure { refusal, .. }) => {
                eprintln!("hirsel dev replay: {}", refusal.message);
                return 1;
            }
        };
        let fallback = fallback_sources(&project);
        let files = sources(&project)
            .map(|s| s.files)
            .unwrap_or_else(|_| fallback.clone());
        let watcher =
            match super::super::notifications::Watch::open(files.iter().chain(&fallback), false) {
                Ok(w) => w,
                Err(e) => {
                    eprintln!("hirsel dev replay: watch failed: {e}");
                    return 1;
                }
            };
        let last_edit = edit(&files);
        Some((wait, fallback, files, watcher, last_edit))
    } else {
        None
    };

    let first = match send_replay(&project, selector, latest) {
        Ok(reply) => reply,
        Err(why) => {
            if machine {
                println!("{}", json!({ "exit_code": 75, "refused": why }));
            } else {
                eprintln!("hirsel dev replay: {why}");
            }
            return 75;
        }
    };
    if render_replay(&first, machine).is_err() {
        return 0;
    }
    let Some((wait, fallback, mut files, mut watcher, mut last_edit)) = watch_state.take() else {
        return first.exit_code;
    };
    if first.refused.is_some() {
        return first.exit_code;
    }

    // Pin the resolved concrete sequence number for subsequent watch iterations
    // so new live calls don't shift `last` while iterating on a fix.
    let pinned_selector = first.seq.to_string();

    while wait.remaining().is_ok() {
        let wake = match watcher.wait(Duration::from_millis(100)) {
            Ok(w) => w,
            Err(_) => break,
        };
        if wake == super::super::notifications::Wake::Reconcile {
            if let Ok(found) = sources(&project) {
                files = found.files;
                if let Ok(next_watch) =
                    super::super::notifications::Watch::open(files.iter().chain(&fallback), false)
                {
                    watcher = next_watch;
                }
            }
        }
        let current_edit = edit(&files);
        if current_edit == last_edit {
            continue;
        }
        last_edit = current_edit;
        match send_replay(&project, &pinned_selector, latest) {
            Ok(reply) => {
                if render_replay(&reply, machine).is_err() {
                    break;
                }
                if reply.refused.is_some() {
                    return reply.exit_code;
                }
            }
            Err(_) => break,
        }
    }
    0
}
