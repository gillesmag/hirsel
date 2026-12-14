//! The ABI for taking, reading, filling and replying to a held call.
use super::*;

/// `provide.next(mut s) -> Option[Call[Op]] waits`: `written` 1 and `value`
/// the new `Call` key, or `written` 0 at quiescence.
/// # Safety
/// Context is running and `served` is a live `Served` key.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_port_next(
    context: *mut Context,
    served: u64,
    site: u64,
) -> Outcome {
    // SAFETY: forwarded; the port is pinned for the run.
    unsafe {
        let registry = &files(context).registry;
        let (provider, handle) = registry.resolve(served);
        let mut request = empty_request(PORT_NEXT, handle, site);
        let mut outcome = drive(context, &provider, &mut request, None);
        if outcome.status == 0 && outcome.written == 1 {
            #[cfg(feature = "record")]
            let provider = if outcome.kind == 1 {
                outcome.kind = 0;
                crate::tape::dir_calls::replay_provider()
            } else {
                source(provider, handle).0
            };
            outcome.value = registry.held(provider, outcome.value, CLOSE_CALL);
        }
        outcome
    }
}

/// The port, call id and port provider state a live `Call` key designates.
#[expect(clippy::unreachable, reason = "a Call designates a port")]
pub(super) unsafe fn call_of<'a>(
    context: *mut Context,
    call: u64,
) -> (&'a Mutex<Port>, u64, *mut u8) {
    // SAFETY: source typing supplies a live Call.
    unsafe {
        let (provider, id) = files(context).registry.resolve(call);
        let Cell::Port(port) = cell(provider.state) else {
            unreachable!("a Call designates a port")
        };
        (port, id, provider.state)
    }
}

/// A private word of a taken call's `Op`: 0 is its tag, then its fields.
/// # Safety
/// Context is running and `call` is a live `Call` key.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_call_word(
    context: *mut Context,
    call: u64,
    i: u64,
    _site: u64,
) -> Outcome {
    // SAFETY: forwarded.
    #[cfg(feature = "record")]
    {
        let (provider, id) = unsafe { files(context).registry.resolve(call) };
        if let Some(outcome) = crate::tape::dir_calls::word(&provider, id, i) {
            return outcome;
        }
    }
    let (port, id, _) = unsafe { call_of(context, call) };
    Outcome {
        value: lock(port).calls[&id]
            .words
            .get(i as usize)
            .copied()
            .unwrap_or(0),
        ..Outcome::default()
    }
}

/// `provide.secret(c, i)`: a SendSecret call's Secret at index `i`, narrowed
/// to the stream's name, as a new designation charged to the server's limit
/// (error tag 2 and the room, from which it raises Capacity). Any other call,
/// or an index past the call's secrets, fails the server.
/// # Safety
/// Context is running and `call` is a live `Call` key.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_call_secret(
    context: *mut Context,
    call: u64,
    i: u64,
    site: u64,
) -> Outcome {
    // SAFETY: forwarded.
    unsafe {
        let (port, id, _) = call_of(context, call);
        let secret = lock(port).calls[&id]
            .secret
            .as_ref()
            .and_then(|secrets| secrets.get(i as usize).cloned());
        let Some(secret) = secret else {
            causes::record(&mut *context, cause::Cause::fail(Default::default(), site));
            return Outcome::CANCELLED;
        };
        hirsel_rt_host::secret::designate(context, secret)
    }
}

/// `provide.fill(mut s, mut c, b)`: stage the first bytes of `b` in the room,
/// at most what the call's `room` still offers; returns how many it took. A
/// room too short for them raises Capacity in the server.
/// # Safety
/// Context is running, `served` a live `Served` key, `call` a live `Call` key
/// and `b` a live Bytes carrier.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_port_fill(
    context: *mut Context,
    served: u64,
    call: u64,
    b: *const Buffer,
    _site: u64,
) -> Outcome {
    // SAFETY: forwarded.
    unsafe {
        let registry = &files(context).registry;
        let (provider, id) = registry.resolve(call);
        let own = registry.resolve(served);
        let bytes = request_bytes((*b).data, (*b).len);
        #[cfg(feature = "record")]
        if let Some(outcome) = crate::tape::dir_calls::fill(&provider, id, own, bytes) {
            return outcome;
        }
        #[cfg(feature = "record")]
        let recorded = crate::tape::dir_calls::recorded(&provider, id);
        let (port, _, state) = call_of(context, call);
        #[cfg(feature = "record")]
        let own = source(own.0, own.1);
        let (own, root) = own;
        let (outcome, settled) = fill_live(port, id, state, own, root, bytes);
        #[cfg(feature = "record")]
        if let Some(recorded) = recorded {
            use hirsel_tape_format::{CallAction, CallResult};
            let matching = own.state == state && root == lock(port).root;
            let result = if settled {
                CallResult::Settled
            } else {
                response(outcome)
            };
            recorded.observe(
                CallAction::Fill,
                crate::tape::dir_calls::fill_args(matching, bytes),
                result,
            );
        }
        let _ = settled;
        outcome
    }
}

#[expect(clippy::expect_used, reason = "a live call or handle is registered")]
fn fill_live(
    port: &Mutex<Port>,
    id: u64,
    state: *mut u8,
    own: Provider,
    root: u64,
    bytes: &[u8],
) -> (Outcome, bool) {
    let mut p = lock(port);
    let vocab = p.vocab;
    let c = &p.calls[&id];
    if own.state != state || root != p.root || c.settled() {
        return (Outcome::default(), true);
    }
    let offered = call_room(vocab, &c.words).saturating_sub(c.staged.len() as u64);
    let take = offered.min(bytes.len() as u64);
    let available = p.room - p.used;
    if take > available {
        return (refused(take, available), false);
    }
    p.used += take;
    let c = p.calls.get_mut(&id).expect("live call");
    c.staged.extend_from_slice(&bytes[..take as usize]);
    (
        Outcome {
            value: take,
            ..Outcome::default()
        },
        false,
    )
}

/// `provide.reply`'s commit: settle the call with the reply's tag and words
/// and ready its caller. `value` 1 is Withdrawn: the call was settled first,
/// or its caller has a cancellation pending that it observes (NOTES 16). A
/// `Call` of another port is consumed as a dropped one and withdrawn (NOTES
/// 20). A reply that does not answer the call's operation, or names an id it
/// may not issue, settles the caller as sealed and fails the server (`Fail`);
/// a new handle the room cannot hold is a Capacity refusal.
/// # Safety
/// Context is running, `served` is a live `Served` key and `call` a live
/// `Call` key, consumed here.
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn hirsel_core_port_reply(
    context: *mut Context,
    served: u64,
    call: u64,
    tag: u64,
    w0: u64,
    w1: u64,
    w2: u64,
    w3: u64,
    w4: u64,
    w5: u64,
    site: u64,
) -> Outcome {
    let w = [w0, w1, w2, w3, w4, w5];
    // SAFETY: forwarded; the Call's carrier is consumed, never closed.
    let (registry, (provider, id)) = unsafe {
        let registry = &files(context).registry;
        (registry, registry.take_held(call))
    };
    let own = registry.resolve(served);
    #[cfg(feature = "record")]
    {
        use hirsel_tape_format::{CallAction, CallResult};
        if let Some(outcome) = crate::tape::dir_calls::reply(&provider, id, own, tag, w) {
            if outcome.status == Outcome::CANCELLED.status {
                unsafe {
                    causes::record(&mut *context, cause::Cause::fail(Default::default(), site))
                };
            }
            return outcome;
        }
        if let Some(recorded) = crate::tape::dir_calls::recorded(&provider, id) {
            let matching = crate::tape::dir_calls::same_mount(recorded, own);
            let outcome =
                unsafe { reply_live(context, provider, id, source(own.0, own.1), tag, w, site) };
            let result = if outcome.value == 1 && outcome.error == IoError::OK {
                CallResult::Settled
            } else {
                response(outcome)
            };
            recorded.observe(
                CallAction::Reply,
                crate::tape::dir_calls::reply_args(matching, tag, w),
                result,
            );
            return outcome;
        }
    }
    #[cfg(feature = "record")]
    let own = source(own.0, own.1);
    // SAFETY: forwarded to the live port.
    unsafe { reply_live(context, provider, id, own, tag, w, site) }
}

/// The Call's registry key was consumed before committing its live reply.
#[expect(
    clippy::expect_used,
    clippy::unreachable,
    clippy::unwrap_used,
    reason = "a live call or handle is registered"
)]
unsafe fn reply_live(
    context: *mut Context,
    provider: Provider,
    id: u64,
    own: (Provider, u64),
    tag: u64,
    w: [u64; 6],
    site: u64,
) -> Outcome {
    // SAFETY: the run pins the port.
    let Cell::Port(port) = (unsafe { cell(provider.state) }) else {
        unreachable!("a Call designates a port")
    };
    let withdrawn = Outcome {
        value: 1,
        ..Outcome::default()
    };
    let mut p = lock(port);
    if let Some(call) = p.calls.get_mut(&id) {
        call.held = false;
    }
    let (own, root) = own;
    let foreign =
        own.state != provider.state || root != p.root || id < p.first_call || p.withdrawn.is_some();
    let notice = !foreign && is_notice(p.vocab, p.calls[&id].words[0]);
    if notice {
        // A Released notice needs no reply; `Done` acknowledges it.
        p.prune(id);
        if tag == R_DONE {
            return Outcome::default();
        }
        drop(p);
        // SAFETY: the server's running context records its failure.
        unsafe { causes::record(&mut *context, cause::Cause::fail(Default::default(), site)) };
        return Outcome::CANCELLED;
    }
    let live = p.calls.get(&id).is_some_and(|call| !call.settled());
    if foreign || !live || tasks::call_cancelled(p.calls[&id].token()) {
        let token = if foreign { p.close_call(id) } else { None };
        p.free_staged(id);
        p.prune(id);
        drop(p);
        ready_all(token);
        return withdrawn;
    }
    let unix = if p.vocab == Vocab::Net {
        // SAFETY: a live call's request stays pinned until it settles.
        UnixOperation::describe(unsafe { (*p.calls[&id].request).operation })
            .map(|op| unix_reply(op.reply))
    } else {
        None
    };
    let call = &p.calls[&id];
    let profiled = p.vocab == Vocab::Net
        && hirsel_core_net::tls::negotiation::served_profile(&call.words) != 0;
    let receipt = if profiled && matches!(tag, R_SECURED | R_ACCEPTED) {
        let Some((receipt, _)) =
            hirsel_core_net::tls::negotiation::served_receipt(&call.words, &call.staged)
        else {
            let token = p.settle(id, hirsel_rt_host::net::tls_failure(11, 0));
            drop(p);
            ready_all(token);
            return Outcome::default();
        };
        Some(receipt)
    } else {
        None
    };
    let Some(outcome) = answer(&p, &p.calls[&id], unix.map(|(reply, _)| reply), tag, w) else {
        let token = p.close_call(id);
        drop(p);
        ready_all(token);
        // SAFETY: the server's running context records its failure.
        unsafe { causes::record(&mut *context, cause::Cause::fail(Default::default(), site)) };
        return Outcome::CANCELLED;
    };
    let mut outcome = outcome;
    let kind = match (p.vocab, tag) {
        (Vocab::Dir, R_FILE) => Some(Kind::File),
        (Vocab::Dir, R_DIR) => Some(Kind::Dir),
        (Vocab::Dir, R_ENTRIES) => Some(Kind::Entries),
        (Vocab::Net, R_SOCKET) => Some(Kind::Socket),
        (Vocab::Net, R_LISTENER) => Some(Kind::Listener),
        (Vocab::Net, tag) => unix
            .filter(|&(reply, _)| tag == reply)
            .and_then(|(_, kind)| kind),
        _ => None,
    };
    let count = if kind.is_some() {
        1
    } else if (p.vocab, tag) == (Vocab::Exec, exec::STARTED) {
        w[..4].iter().filter(|&&id| id != 0).count() as u64
    } else if p.vocab == Vocab::Net && tag == udp::SOCKETS {
        w[5]
    } else {
        0
    };
    let needed = count * HANDLE_ROOM;
    let available = p.room - p.used;
    if available < needed {
        let token = p.close_call(id);
        drop(p);
        ready_all(token);
        return refused(needed, available);
    }
    let mut sequence = 0..0;
    if count != 0 {
        let order = std::sync::atomic::Ordering::Relaxed;
        // SAFETY: the live caller keeps the Unit's file registry installed.
        let next_key = &unsafe { files(context) }
            .registry
            .run_grants()
            .next_port_key;
        let reserved = next_key.fetch_update(order, order, |next| {
            next.checked_add(count).filter(|end| *end <= PORT_KEYS >> 2)
        });
        let Ok(start) = reserved else {
            drop(p);
            run_stop::stop_static(b"HostHandles");
        };
        sequence = start..start + count;
        p.used += needed;
    }
    if p.vocab == Vocab::Net && udp::operation(p.calls[&id].words[0]) {
        return udp::reply(p, id, tag, w, outcome, sequence);
    }
    if let Some(kind) = kind {
        let mut handle = Handle::new(kind);
        if p.vocab == Vocab::Net {
            let call_words = p.calls[&id].words;
            if matches!(call_words[0], NET_CONNECT_WITH | NET_LISTEN_WITH) {
                handle.stamp_flags =
                    hirsel_core_net::tcp_options::served_stamp_flags(call_words[6]);
            } else if call_words[0] == NET_ACCEPT {
                handle.stamp_flags = p
                    .handles
                    .get(&call_words[1])
                    .map_or(0, |listener| listener.stamp_flags);
            }
        }
        p.handles.insert(w[0], handle);
        outcome.value = p.issue_key(w[0], sequence.next().unwrap());
    }
    if p.vocab == Vocab::Net && matches!(tag, R_SOCKET | R_LISTENER | R_ADDRESS) {
        // SAFETY: the unsettled IP operation pins its address output.
        unsafe {
            let n = (*p.calls[&id].request)
                .path
                .cast_mut()
                .cast::<hirsel_rt_host::net::NetworkRequest>();
            (*n).address = hirsel_rt_host::net::Address {
                family: w[1] as u8,
                hi: w[2],
                lo: w[3],
                port: w[4] as u16,
            };
        }
    }
    if (p.vocab, tag) == (Vocab::Exec, exec::STARTED) {
        p.handles.insert(w[0], Handle::new(Kind::Proc));
        outcome.value = p.issue_key(w[0], sequence.next().unwrap());
        let mut pipes = [0; 3];
        for (i, &pipe) in w[1..4].iter().enumerate().filter(|&(_, id)| *id != 0) {
            let (kind, part) = if i == 0 {
                (Kind::PipeWrite, 2)
            } else {
                (Kind::PipeRead, 1)
            };
            p.handles.insert(pipe, Handle::new(kind));
            pipes[i] = p.issue_key(pipe, sequence.next().unwrap()) | part;
        }
        // SAFETY: the caller is unsettled and lends SpawnCall through delivery.
        unsafe {
            let request = &*p.calls[&id].request;
            (*request.path.cast_mut().cast::<Call<SpawnCall>>())
                .data
                .pipes = pipes;
        }
    }
    if (p.vocab, tag) == (Vocab::Net, R_SECURED) && p.calls[&id].words[0] == NET_VERIFY {
        // The chosen protocol's index, the client's staged name and the
        // peer digest go to the caller; the stream's write half is now live.
        // SAFETY: the call is unsettled, so its caller's request is pinned.
        unsafe {
            let c = &p.calls[&id];
            let accept = &mut *(*c.request)
                .path
                .cast_mut()
                .cast::<hirsel_rt_host::tls_server::TlsAcceptRequest>();
            if let Some(receipt) = receipt {
                accept.receipt = receipt;
            }
            *accept.protocol_out = if w[0] == 1 { w[1] } else { u64::MAX };
            let mut peer = [0; 32];
            for (i, word) in w[2..6].iter().enumerate() {
                peer[i * 8..i * 8 + 8].copy_from_slice(&word.to_be_bytes());
            }
            let name = if profiled {
                &c.staged[hirsel_core_net::tls::negotiation::Negotiation::SIZE..]
            } else {
                &c.staged
            };
            assert!(
                accept.deliver_staged_client(name, peer),
                "validated client name"
            );
            let key = (*c.request).handle;
            if let Some(&h) = p.keys.get(&(key & !3)) {
                p.handles
                    .update(&h, |h| h.write = Some(State::Live))
                    .expect("live socket");
            }
        }
    } else if (p.vocab, tag) == (Vocab::Net, R_SECURED) {
        // The chosen protocol and the peer digest (big-endian words) go to
        // the caller's outputs; the stream's write half is now live.
        // SAFETY: the call is unsettled, so its caller's request is pinned.
        unsafe {
            let c = &p.calls[&id];
            let tls = &mut *(*c.request)
                .path
                .cast_mut()
                .cast::<hirsel_rt_host::tls::TlsRequest>();
            if let Some(receipt) = receipt {
                tls.receipt = receipt;
            }
            let protocol = &mut *tls.protocol_out;
            protocol.len = 0;
            if w[0] == 1 {
                let mut wire = hirsel_rt_host::tls::view_bytes(&tls.alpn);
                for _ in 0..w[1] {
                    wire = &wire[1 + usize::from(wire[0])..];
                }
                let chosen = &wire[1..1 + usize::from(wire[0])];
                ptr::copy_nonoverlapping(chosen.as_ptr(), protocol.data, chosen.len());
                protocol.len = chosen.len();
            }
            let peer = &mut *tls.peer_out;
            for (i, word) in w[2..6].iter().enumerate() {
                peer[i * 8..i * 8 + 8].copy_from_slice(&word.to_be_bytes());
            }
            let key = (*c.request).handle;
            if let Some(&h) = p.keys.get(&(key & !3)) {
                p.handles
                    .update(&h, |h| h.write = Some(State::Live))
                    .expect("live socket");
            }
        }
    }
    if (p.vocab, tag) == (Vocab::Net, R_ACCEPTED) {
        // The chosen protocol's index goes to the caller; the stream's
        // write half is now live.
        // SAFETY: the call is unsettled, so its caller's request is pinned.
        unsafe {
            let c = &p.calls[&id];
            let accept = &mut *(*c.request)
                .path
                .cast_mut()
                .cast::<hirsel_rt_host::tls_server::TlsAcceptRequest>();
            if let Some(receipt) = receipt {
                accept.receipt = receipt;
            }
            *accept.protocol_out = if w[0] == 1 { w[1] } else { u64::MAX };
            let key = (*c.request).handle;
            if let Some(&h) = p.keys.get(&(key & !3)) {
                p.handles
                    .update(&h, |h| h.write = Some(State::Live))
                    .expect("live socket");
            }
        }
    }
    if (p.vocab, tag) == (Vocab::Net, R_STAMPED_COUNT) {
        // SAFETY: the unsettled RECV_STAMPED call pins its TcpOptionRequest.
        unsafe {
            let c = &p.calls[&id];
            let req = &*(*c.request)
                .path
                .cast::<hirsel_rt_host::net::TcpOptionRequest>();
            if !req.rx_stamp_out.is_null() {
                let stamp = if w[1] == 1 {
                    Some(hirsel_core_net::tcp_options::RxStamp {
                        domain: hirsel_core_net::tcp_options::TimestampDomain::from_tag(w[2] as u8)
                            .expect("checked domain"),
                        quality: hirsel_core_net::tcp_options::StampQuality::from_tag(w[3] as u8)
                            .expect("checked quality"),
                        ns: w[4],
                    })
                } else {
                    None
                };
                req.rx_stamp_out
                    .write(hirsel_core_net::tcp_options::RxStampAbi::encode(stamp));
            }
        }
    }
    let c = &p.calls[&id];
    if !profiled
        && !c.staged.is_empty()
        && !((p.vocab == Vocab::Exec
            || (p.vocab, c.words[0]) == (Vocab::Net, SERVED_DATAGRAM_RECV)
            || (p.vocab, c.words[0]) == (Vocab::Net, NET_TCP_OPTIONS)
            || (p.vocab, c.words[0]) == (Vocab::Net, NET_TCP_INFO)
            || (p.vocab, c.words[0]) == (Vocab::Dir, DirOp::Mkstemp.word()))
            && outcome.error != IoError::OK)
        && (p.vocab, c.words[0]) != (Vocab::Net, NET_VERIFY)
    {
        // The commit copies the staged bytes into the caller's spare
        // capacity, which `fill` bounded by the call's room.
        // SAFETY: the call is unsettled, so its caller's request is pinned.
        unsafe {
            let b = &mut (*c.request).buffer;
            if (p.vocab, c.words[0]) == (Vocab::Net, NET_HELLO) {
                let hello = &*(*c.request)
                    .path
                    .cast::<hirsel_rt_host::tls_server::HelloRequest>();
                hello.deliver(&c.staged, outcome.value as usize);
            } else if (p.vocab, c.words[0]) == (Vocab::Net, NET_RESOLVE) {
                // Records become the caller's Ip elements; `answer` checked them.
                let addresses = hirsel_core_net::ip_records(&c.staged).expect("checked records");
                hirsel_rt_host::resolve::append(b, &addresses);
            } else if (p.vocab, c.words[0]) == (Vocab::Net, NET_TCP_OPTIONS) {
                let abi =
                    hirsel_core_net::tcp_options::TcpEffectiveOptionsAbi::from_wire(&c.staged)
                        .expect("checked effective options");
                let req = &*(*c.request)
                    .path
                    .cast::<hirsel_rt_host::net::TcpOptionRequest>();
                req.effective_out.write(abi);
            } else if (p.vocab, c.words[0]) == (Vocab::Net, NET_TCP_INFO) {
                let abi = hirsel_core_net::tcp_options::TcpInfoAbi::from_wire(&c.staged)
                    .expect("checked tcp info");
                let req = &*(*c.request)
                    .path
                    .cast::<hirsel_rt_host::net::TcpOptionRequest>();
                req.info_out.write(abi);
            } else {
                ptr::copy_nonoverlapping(c.staged.as_ptr(), b.data.add(b.len), c.staged.len());
                b.len += c.staged.len();
            }
        }
    }
    let token = p.settle(id, outcome);
    drop(p);
    ready_all(token);
    Outcome::default()
}

#[cfg(feature = "record")]
fn response(outcome: Outcome) -> hirsel_tape_format::CallResult {
    use hirsel_tape_format::CallResult;
    if outcome.status != 0 {
        CallResult::Failed
    } else if outcome.error.tag == 1 {
        CallResult::Capacity {
            requested: outcome.value,
            available: outcome.written,
        }
    } else {
        CallResult::Success(outcome.value)
    }
}

#[cfg(feature = "record")]
fn source(provider: Provider, handle: u64) -> (Provider, u64) {
    crate::tape::dir_grants::source(&provider, handle).unwrap_or((provider, handle))
}
