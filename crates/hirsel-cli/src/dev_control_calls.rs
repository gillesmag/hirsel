//! `b"calls"` and `b"replay "` control-socket handlers plus CLI clients for
//! `hirsel dev calls` and `hirsel dev replay <SEQ|last> [--watch] [--json]`.
use super::super::{fallback_sources, sources};
use super::{IO_WAIT, State, at_socket, edit, eval_control, socket_path};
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
    time::Duration,
};

pub(super) const CALLS_CMD: &[u8] = b"calls";
pub(super) const REPLAY_PREFIX: &[u8] = b"replay ";
const MAX_CONCURRENT_REPLAY: usize = 8;
const REPLAY_IO_WAIT: Duration = Duration::from_secs(90);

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
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct ReplayWireReply {
    pub(crate) exit_code: i32,
    pub(crate) seq: u64,
    pub(crate) entry_path: String,
    pub(crate) entry_kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) pre_call_version: Option<u64>,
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
    seq: u64,
    entry_path: String,
    entry_kind: String,
    pre_call_version: Option<u64>,
    old_outcome: Option<Value>,
    reason: String,
) -> ReplayWireReply {
    ReplayWireReply {
        exit_code: 1,
        seq,
        entry_path,
        entry_kind,
        pre_call_version,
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
            0,
            String::new(),
            String::new(),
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
                0,
                String::new(),
                String::new(),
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
    let Some(ring) = &state.calls else {
        return refused_reply(
            0,
            String::new(),
            String::new(),
            None,
            None,
            "call ring is not enabled on this dev session".into(),
        );
    };
    let record = match ring.lock().unwrap().get(&req.selector) {
        Ok(rec) => rec,
        Err(why) => {
            return refused_reply(0, String::new(), String::new(), None, None, why);
        }
    };
    let old_outcome = record
        .outcome_json
        .clone()
        .or_else(|| Some(Value::String(record.outcome_tag.clone())));
    if !matches!(record.entry_kind.as_str(), "Query" | "Transact" | "Compute") {
        return refused_reply(
            record.seq,
            record.entry_path.clone(),
            record.entry_kind.clone(),
            record.pre_call_version,
            old_outcome,
            format!(
                "{} entries cannot be speculatively replayed; use hirsel dev --record and tape replay",
                record.entry_kind
            ),
        );
    }

    let spec = EvalReplaySpec {
        entry_path: record.entry_path.clone(),
        entry_kind: record.entry_kind.clone(),
        args_hex: record.args_hex.clone(),
        caller_issuer: record.caller_issuer,
        caller_subject_hex: record.caller_subject_hex.clone(),
    };
    let mut eval_req = EvalWireRequest {
        source: String::new(),
        is_module: false,
        in_package: Some(req.project.clone()),
        dev_dir: (record.entry_kind != "Compute").then(|| req.project.clone()),
        at_selector: record
            .pre_call_version
            .filter(|&v| v > 0)
            .map(|v| format!("version:0,{v}")),
        what_if: record.entry_kind == "Transact",
        replay: Some(spec),
        ..EvalWireRequest::default()
    };

    let mut eval_reply = eval_control::eval_on_worker(state, eval_req.clone());
    let mut expired_note = None;
    if eval_reply.exit_code != 0
        && eval_req.at_selector.is_some()
        && eval_reply.diagnostics.iter().any(|d| {
            d.rule == "DESK"
                && (d.message.contains("BelowFloor") || d.message.contains("SnapshotExpired"))
        })
    {
        eval_req.at_selector = None;
        eval_reply = eval_control::eval_on_worker(state, eval_req);
        expired_note =
            Some("pre-call snapshot expired from dev timeline; replayed against latest".to_owned());
    }
    if let Some(note) = expired_note {
        eval_reply.receipt.notes.push(note);
    }

    ReplayWireReply {
        exit_code: eval_reply.exit_code,
        seq: record.seq,
        entry_path: record.entry_path,
        entry_kind: record.entry_kind,
        pre_call_version: record.pre_call_version,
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

/// CLI client for `hirsel dev calls [DIR] [--json]`.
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

fn send_replay(project: &Path, selector: &str) -> Result<ReplayWireReply, String> {
    let req = ReplayWireRequest {
        selector: selector.to_owned(),
        project: project.to_string_lossy().into_owned(),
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
    if !reply.diagnostics.is_empty() {
        for d in &reply.diagnostics {
            writeln!(out, "error[{}]: {}", d.rule, d.message)?;
        }
        return out.flush();
    }
    let ver = reply
        .pre_call_version
        .map(|v| format!("@v{v}"))
        .unwrap_or_else(|| "@latest".into());
    let old = reply
        .old_outcome
        .as_ref()
        .map(|v| serde_json::to_string(v).unwrap_or_default())
        .unwrap_or_else(|| "?".into());
    let new = reply.new_value.as_deref().unwrap_or("<none>");
    writeln!(
        out,
        "replay #{} {} {} : {} -> {}",
        reply.seq, reply.entry_path, ver, old, new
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

/// CLI client for `hirsel dev replay <SEQ|last> [DIR] [--watch] [--json]`.
pub(super) fn run_replay(
    selector: Option<&str>,
    directory: Option<&str>,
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

    let first = match send_replay(&project, selector) {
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
        match send_replay(&project, &pinned_selector) {
            Ok(reply) => {
                if render_replay(&reply, machine).is_err() {
                    break;
                }
            }
            Err(_) => break,
        }
    }
    0
}
