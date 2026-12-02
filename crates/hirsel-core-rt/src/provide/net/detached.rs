//! NET-20: a served socket's call that no task waits on. A shared receive
//! owns the request and the storage it borrows; the port holds the call as
//! any other, and its settling names the call to the shared receive instead
//! of readying a task.
use super::super::*;
use super::net_port;
use hirsel_rt_host::net::Completions;
use std::sync::Arc;

/// A detached call's token bit, which no operation's token has.
pub(in crate::provide) const DETACHED: u64 = 1 << 63;

/// Each unsettled or uncollected detached call's shared receive.
static WAKES: Mutex<BTreeMap<u64, Arc<Completions>>> = Mutex::new(BTreeMap::new());

/// A detached call settled: tell its shared receive, once.
pub(in crate::provide) fn completed(token: u64) {
    let wake = lock(&WAKES).get(&token).cloned();
    if let Some(wake) = wake {
        wake.complete(token);
    }
}

/// # Safety
/// `request` and all it borrows stay in place until `detached_collect`
/// returns the call's outcome.
#[unsafe(export_name = "hirsel_rt_port_detach")]
unsafe fn detach(
    provider: &Provider,
    request: *mut Request,
    token: u64,
    wake: &Arc<Completions>,
) -> Option<Outcome> {
    let denied = Outcome {
        error: IoError { tag: 1, code: 0 },
        ..Outcome::default()
    };
    let Some(port) = net_port(provider) else {
        return Some(denied);
    };
    let mut p = lock(port);
    // SAFETY: the shared receive pins its request.
    let call = unsafe { &*request };
    if p.vocab != Vocab::Net {
        return Some(denied);
    }
    if p.withdrawn.is_some() || p.sealed || p.stale(call) {
        return Some(p.closed);
    }
    let Some(words) = p.words(call) else {
        return Some(denied);
    };
    let id = p.next_id;
    p.next_id += 1;
    p.calls.insert(
        id,
        PortCall {
            token,
            request,
            words,
            taken: false,
            held: false,
            answer: None,
            finished: false,
            staged: Vec::new(),
            staged_packets: Vec::new(),
            secret: None,
        },
    );
    lock(&WAKES).insert(token, wake.clone());
    ready_servers(p);
    None
}

/// # Safety
/// `request` is the request `detach` queued under `token`.
#[unsafe(export_name = "hirsel_rt_port_detached_collect")]
unsafe fn detached_collect(
    provider: &Provider,
    request: *const Request,
    token: u64,
    end: bool,
) -> Option<Outcome> {
    let port = net_port(provider)?;
    let end = end.then(|| lock(port).closed);
    // SAFETY: the shared receive pins its request until this returns Some.
    let outcome = unsafe { collect(port, &*request, token, end) };
    if outcome.is_some() || end.is_some() {
        lock(&WAKES).remove(&token);
    }
    outcome
}
