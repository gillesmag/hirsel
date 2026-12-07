//! `b"eval "` handler on the dev control socket, forwarding requests to the
//! session's warm `--dev-build-worker` on a bounded worker thread so the
//! control accept loop stays open for nested `b"desk "` callbacks.
use super::{IO_WAIT, State, at_socket, socket_path};
use crate::eval::{EvalWireReply, EvalWireRequest};
use std::{
    fs,
    io::{self, Read, Write},
    os::unix::net::UnixStream,
    path::Path,
    sync::atomic::{AtomicUsize, Ordering},
    thread,
    time::Duration,
};

pub(super) const EVAL_PREFIX: &[u8] = b"eval ";
const MAX_CONCURRENT_EVAL: usize = 8;
const EVAL_IO_WAIT: Duration = Duration::from_secs(30);

static ACTIVE_EVALS: AtomicUsize = AtomicUsize::new(0);

struct ActiveGuard;
impl Drop for ActiveGuard {
    fn drop(&mut self) {
        ACTIVE_EVALS.fetch_sub(1, Ordering::Relaxed);
    }
}

pub(super) fn spawn_serve(mut peer: UnixStream, state: State, body: Vec<u8>) -> io::Result<()> {
    let prev = ACTIVE_EVALS.fetch_add(1, Ordering::Relaxed);
    if prev >= MAX_CONCURRENT_EVAL {
        ACTIVE_EVALS.fetch_sub(1, Ordering::Relaxed);
        let reply = EvalWireReply {
            exit_code: 1,
            value: None,
            json: None,
            diagnostics: vec![crate::eval::EvalDiagnostic {
                rule: "EVAL".into(),
                message: "too many concurrent dev eval requests".into(),
                file: None,
                line: None,
                column: None,
            }],
            causes: Vec::new(),
            trace: Vec::new(),
            receipt: crate::eval::EvalReceipt {
                status: "diagnostics".into(),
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
            },
        };
        let _ = serde_json::to_writer(&mut peer, &reply);
        return Ok(());
    }
    thread::Builder::new().spawn(move || {
        let _guard = ActiveGuard;
        let _ = serve_eval(peer, &state, &body);
    })?;
    Ok(())
}

fn eval_error(message: String) -> EvalWireReply {
    EvalWireReply {
        exit_code: 1,
        value: None,
        json: None,
        diagnostics: vec![crate::eval::EvalDiagnostic {
            rule: "EVAL".into(),
            message,
            file: None,
            line: None,
            column: None,
        }],
        causes: Vec::new(),
        trace: Vec::new(),
        receipt: crate::eval::EvalReceipt {
            status: "diagnostics".into(),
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
        },
    }
}

fn eval_on_worker(state: &State, req: EvalWireRequest) -> EvalWireReply {
    let mut slot = state.compiler.lock().unwrap();
    if slot.is_none() {
        match super::super::compiler::Compiler::start(state.timing) {
            Ok(worker) => *slot = Some(worker),
            Err(error) => {
                return eval_error(format!("failed to start dev compiler worker: {error}"));
            }
        }
    }
    match slot.as_mut().expect("started compiler").eval(req) {
        Ok(reply) => reply,
        Err(error) => {
            *slot = None;
            eval_error(format!("dev compiler worker failed: {error}"))
        }
    }
}

fn serve_eval(mut peer: UnixStream, state: &State, body: &[u8]) -> io::Result<()> {
    hirsel_host_tools::socket_option(peer.set_write_timeout(Some(EVAL_IO_WAIT)))?;
    let req: EvalWireRequest = match serde_json::from_slice(body) {
        Ok(req) => req,
        Err(error) => {
            let reply = eval_error(format!("malformed dev eval request: {error}"));
            serde_json::to_writer(&mut peer, &reply)?;
            return Ok(());
        }
    };
    let reply = eval_on_worker(state, req);
    serde_json::to_writer(&mut peer, &reply)?;
    Ok(())
}

/// Send one `EvalWireRequest` to a live `hirsel dev` session's warm compiler worker.
pub(crate) fn eval_on_dev(project: &Path, req: &EvalWireRequest) -> Result<EvalWireReply, String> {
    let project = fs::canonicalize(project)
        .map_err(|e| format!("invalid dev directory {}: {e}", project.display()))?;
    let socket = socket_path(&project).map_err(|e| e.to_string())?;
    let mut stream = match at_socket(&socket, |p| UnixStream::connect(p)) {
        Ok(stream) => stream,
        Err(e)
            if matches!(
                e.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
            ) =>
        {
            return Err(format!(
                "no live hirsel dev session for {}",
                project.display()
            ));
        }
        Err(e) => return Err(e.to_string()),
    };
    let peer = hirsel_host_tools::peer_uid(&stream).map_err(|e| e.to_string())?;
    if peer != crate::operator::operator_uid() {
        return Err("dev socket has a different peer UID".into());
    }
    hirsel_host_tools::socket_option(stream.set_read_timeout(Some(EVAL_IO_WAIT)))
        .map_err(|e| e.to_string())?;
    hirsel_host_tools::socket_option(stream.set_write_timeout(Some(IO_WAIT)))
        .map_err(|e| e.to_string())?;
    let mut payload = Vec::from(EVAL_PREFIX);
    serde_json::to_writer(&mut payload, req).map_err(|e| e.to_string())?;
    stream.write_all(&payload).map_err(|e| e.to_string())?;
    stream
        .shutdown(std::net::Shutdown::Write)
        .map_err(|e| e.to_string())?;
    let mut response = Vec::new();
    let max_reply = (crate::operator::MAX_FRAME as u64).max(1 << 20);
    stream
        .take(max_reply)
        .read_to_end(&mut response)
        .map_err(|e| e.to_string())?;
    if response.is_empty() {
        return Err("dev session closed the eval connection".into());
    }
    serde_json::from_slice(&response).map_err(|e| format!("malformed dev eval reply: {e}"))
}

/// Non-blocking check for whether a live `hirsel dev` session exists for `project`.
pub(crate) fn has_live_dev(project: &Path) -> bool {
    let Ok(project) = fs::canonicalize(project) else {
        return false;
    };
    let Ok(socket) = socket_path(&project) else {
        return false;
    };
    // Avoid `socket(2)` when no dev control socket exists on disk (e.g. under
    // the offline LSP test seccomp sandbox).
    if !socket.exists() {
        return false;
    }
    at_socket(&socket, |p| UnixStream::connect(p)).is_ok()
}
