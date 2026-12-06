//! Taking the next call or Released notice in port order.
use super::*;

/// `next`: take the oldest queued call (`written` 1, `value` its id), answer
/// `None` once quiescence woke this wait, or register and stay pending.
pub(super) fn next_step(state: *mut u8, port: &Mutex<Port>, handle: u64, token: u64) -> Step {
    take_next(state, lock(port), handle, token, |_| {})
}

#[expect(clippy::expect_used, reason = "a live call or handle is registered")]
fn take_next(
    state: *mut u8,
    mut port: MutexGuard<'_, Port>,
    handle: u64,
    token: u64,
    on_take: impl FnOnce(&PortCall),
) -> Step {
    if port.withdrawn.is_some() || port.root != handle {
        return done(WITHDRAWN);
    }
    let queued = port.queued();
    let quiesced = port.servers.iter().any(|&(t, q)| t == token && q);
    if queued.is_some() || quiesced {
        port.servers.retain(|&(t, _)| t != token);
        lock(&SERVERS).remove(&token);
        let mut retired = None;
        let id = match queued {
            None => return done(Outcome::default()),
            Some(Queued::Call(id)) => {
                let call = port.calls.get_mut(&id).expect("queued call");
                call.taken = true;
                call.held = true;
                on_take(call);
                id
            }
            Some(Queued::Released(handle, write)) => {
                // The notice's record was reserved with the handle: it leaves
                // the room with the last part's notice, and becomes a Call
                // that needs no reply.
                let h = port.handles.get_mut(&handle).expect("released handle");
                let part = match (h.kind, h.write, write) {
                    (Kind::PipeRead, _, _) | (_, Some(_), false) => 1,
                    (Kind::PipeWrite, _, _) | (_, Some(_), true) => 2,
                    _ => 0,
                };
                if write {
                    h.write = Some(State::Gone);
                } else {
                    h.state = State::Gone;
                }
                if h.done() {
                    port.handles.remove(&handle);
                    port.used -= HANDLE_ROOM;
                    retired = port.udp_retired.remove(&handle);
                }
                let id = port.next_id;
                port.next_id += 1;
                let words = notice(port.vocab, handle, part);
                let call = PortCall {
                    token: 0,
                    request: ptr::null_mut(),
                    source_handle: 0,
                    words,
                    taken: true,
                    held: true,
                    answer: None,
                    finished: true,
                    staged: Vec::new(),
                    staged_packets: Vec::new(),
                    secret: None,
                };
                on_take(&call);
                port.calls.insert(id, call);
                id
            }
        };
        drop(port);
        drop(retired);
        return done(Outcome {
            value: id,
            written: 1,
            ..Outcome::default()
        });
    }
    if !port.servers.iter().any(|&(t, _)| t == token) {
        port.servers.push((token, false));
        register(&SERVERS, token, state);
    }
    pending()
}

/// Resume a promoted capture wait. A caller may settle as soon as the port
/// unlocks, so the recorder owns the words and input bytes before that point.
#[cfg(feature = "record")]
pub(crate) fn record_dir_next(provider: &Provider, root: u64, token: u64) -> (Step, Vec<u8>) {
    let mut payload = Vec::new();
    if !owns(provider) {
        return (done(WITHDRAWN), payload);
    }
    // SAFETY: the cell provider pins its slot for the run.
    let Cell::Port(port) = (unsafe { cell(provider.state) }) else {
        return (done(WITHDRAWN), payload);
    };
    let port = lock(port);
    if port.vocab != Vocab::Dir {
        return (done(WITHDRAWN), payload);
    }
    let step = take_next(provider.state, port, root, token, |call| {
        // Format 27 carries nine little-endian words. Dir uses at most
        // four, including its tag. Released has no caller storage.
        for word in &call.words[..9] {
            payload.extend_from_slice(&word.to_le_bytes());
        }
        // SAFETY: queued() selected an unsettled call or a Released notice.
        // The caller cannot retire its request while we hold this lock.
        for bytes in unsafe { fields::dir_fields(call) } {
            payload.extend_from_slice(bytes);
        }
    });
    (step, payload)
}
