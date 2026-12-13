use super::*;
use hirsel_rt_kernel::recording::TAPE_COUNTS;

/// Normalize a provider outcome and assign newly created object ordinals at
/// production, before another task can observe the completion.
#[expect(
    clippy::unwrap_used,
    reason = "a typed resource is registered before its delivery"
)]
pub(super) unsafe fn record_out(
    live: &mut Live,
    generation: u32,
    r: &Request,
    before: usize,
    inner: Inner,
    mut o: Outcome,
) -> (Out, Outcome, Delivery) {
    let ordinal = ordinal_of(r.handle);
    if o.status == 0 && o.error == IoError::OK {
        // The tape records the refusal that the caller observes for a provider
        // which reports success without the requested evidence.
        let supported = unsafe {
            match r.operation {
                TLS_CONNECT_PROFILED => {
                    let tls = &*r.path.cast::<hirsel_rt_host::tls::TlsRequest>();
                    tls.receipt.permits(tls.profile, tls.authentication())
                }
                TLS_ACCEPT_PROFILED => {
                    let tls = &*r
                        .path
                        .cast::<hirsel_rt_host::tls_server::TlsAcceptRequest>();
                    tls.receipt.permits(tls.profile, tls.authentication())
                }
                _ => true,
            }
        };
        if !supported {
            o = hirsel_rt_host::net::tls_failure(11, 0);
        }
    }
    let ok = o.status == 0 && o.error == IoError::OK;
    if ok && matches!(r.operation, CRED_FETCH | STDIN_SECRET) {
        // The fetched key or prompted line is designated by this delivery's
        // tape position.
        o.value = live.schedule.events + 1;
    }
    let failed = Status::Error {
        tag: o.error.tag,
        code: u64::from(o.error.code),
    };
    let status = match (r.operation, o.error.tag) {
        (EXEC_SIGNAL | EXEC_RESIZE, 3) => Status::Aborted,
        (EXEC_WAIT, 0) => Status::Ok,
        (EXEC_WAIT, 2) => Status::TimedOut,
        (EXEC_WAIT, 3) => Status::Aborted,
        (EXEC_WAIT, _) => failed,
        (op, 0) if waiting_io(op) => Status::Ok,
        (op, 6) if waiting_io(op) => Status::TimedOut,
        (op, 7) if waiting_io(op) => Status::Aborted,
        (op, _) if waiting_io(op) => failed,
        _ if o.error == IoError::OK => Status::Ok,
        _ => failed,
    };
    let mut out = Out {
        status,
        value: o.value,
        written: has_written(r.operation, status).then_some(o.written),
        payload: vec![],
        send: None,
        post_publish: None,
    };
    let mut answer = o;
    if r.operation == MEDIA_AGREEMENT {
        // The ordinal names the schedule; the frame's value stays the verdict.
        o.written = live.schedule.events + 1;
        answer.written = o.written;
    }
    let mut created = None;
    if ok && udp_operation(r.operation) {
        let mut handles = Vec::new();
        if hirsel_rt_host::udp_net::record::creates(r.operation) {
            out.value = live.objects.len() as u64 + 1;
            // SAFETY: the successful UDP creation initialized every promised handle.
            for key in unsafe { hirsel_rt_host::udp_net::record::created(r, o.value) } {
                live.objects.push(Object {
                    inner: Some(Inner {
                        provider: inner.provider,
                        handle: key,
                    }),
                    open_resource: false,
                });
                handles.push(handle(generation, live.objects.len()));
                live.typed_resources
                    .insert(live.objects.len(), Resource::new(ResourceKind::Udp, 0));
            }
        }
        // SAFETY: the request pins its successful UDP delivery.
        unsafe { hirsel_rt_host::udp_net::record::record(r, &mut out, handles) };
    }
    let unix_reply = UnixOperation::describe(r.operation).map(|op| op.reply);
    let unix_kind = unix_reply.and_then(unix::kind);
    if ok && (creates_object(r.operation) || unix_kind.is_some()) {
        live.objects.push(Object {
            inner: Some(Inner {
                provider: inner.provider,
                handle: o.value,
            }),
            open_resource: matches!(r.operation, OPEN | ENTRIES | MKSTEMP),
        });
        out.value = live.objects.len() as u64;
        answer.value = handle(generation, live.objects.len());
        created = Some(answer.value);
        dir_grants::derived(live, ordinal, live.objects.len());
        super::units::item_grants::derived_dir(live, r.operation, ordinal, live.objects.len());
        if let Some(kind) = unix_kind {
            live.typed_resources
                .insert(live.objects.len(), Resource::new(kind, 0));
        }
    }
    super::units::crossing::delivered(live, r, before, created.is_some(), o.error.tag);
    if ok && r.operation == EXEC_SPAWN {
        live.typed_resources
            .insert(live.objects.len(), Resource::new(ResourceKind::Proc, 0));
        // SAFETY: spawn pins its private output slots through delivery.
        let call = unsafe {
            &mut (*r
                .path
                .cast_mut()
                .cast::<hirsel_rt_host::exec_runtime::Call<hirsel_rt_host::exec_runtime::SpawnCall>>())
            .data
        };
        for (i, pipe) in call.pipes.iter_mut().enumerate() {
            if *pipe == 0 {
                put_varint(&mut out.payload, 0);
                continue;
            }
            let part = if i == 0 { 2 } else { 1 };
            live.objects.push(Object {
                inner: Some(Inner {
                    provider: inner.provider,
                    handle: *pipe & !3,
                }),
                open_resource: false,
            });
            live.typed_resources
                .insert(live.objects.len(), Resource::new(ResourceKind::Pipe, part));
            put_varint(&mut out.payload, live.objects.len() as u64);
            *pipe = (live.objects.len() as u64) << 2 | u64::from(part);
        }
    }
    if ok && r.operation == CLOSE && r.mode == hirsel_rt_host::exec_runtime::PROC_CLOSE {
        live.typed_resources.remove(&ordinal);
    }
    if ok && r.operation == CLOSE && r.mode == hirsel_rt_host::udp_net::record::CLOSE_MODE {
        live.typed_resources.remove(&ordinal);
    }
    if ok && r.operation == CLOSE && r.mode & !3 == hirsel_rt_host::net::SOCKET_CLOSE {
        let entry = live.typed_resources.get_mut(&ordinal).unwrap();
        entry.parts &= !(1 << (r.mode & 3));
        if entry.parts == 0 {
            live.typed_resources.remove(&ordinal);
        }
        out.value = 0;
    }
    if (ok && matches!(r.operation, CLOSE | CLOSE_ENTRIES))
        || super::close_replay::ordered_close(r)
        || r.operation == RELEASE
    {
        live.objects[ordinal - 1].open_resource = false;
    }
    if clock(r.operation) {
        let prev = live
            .clocks
            .insert((r.operation, ordinal as u64), o.value)
            .unwrap_or(0);
        out.value = zz(o.value.wrapping_sub(prev) as i64);
    }
    if ok && matches!(r.operation, LISTEN | ACCEPT | LOCAL_ADDR | PEER_ADDR) {
        // SAFETY: the source wrote the address into the pinned network operand.
        let network = unsafe { &*r.path.cast::<hirsel_rt_host::net::NetworkRequest>() };
        out.payload = address_bytes(network.address).to_vec();
    } else if ok && matches!(r.operation, STAT | STAT_FILE) {
        out.payload.push(o.kind);
        out.payload.extend_from_slice(&o.written.to_le_bytes());
        // SAFETY: a successful STAT initialized eight inode bytes in its result carrier.
        out.payload.extend_from_slice(unsafe {
            std::slice::from_raw_parts(r.buffer.data.add(before), r.buffer.len - before)
        });
    } else if ok && unix_reply == Some(UnixReply::Packet) {
        out.payload.push(o.kind);
        if r.buffer.len > before {
            // SAFETY: receive initialized exactly its appended bytes.
            out.payload.extend(unsafe {
                std::slice::from_raw_parts(r.buffer.data.add(before), r.buffer.len - before)
            });
        }
    } else if ok && r.operation == RESOLVE {
        // SAFETY: the resolve provider initialized these Ip elements in spare.
        for i in before..r.buffer.len {
            let ip = unsafe { r.buffer.data.cast::<hirsel_core_net::Ip>().add(i).read() };
            out.payload
                .extend_from_slice(&hirsel_core_net::ip_record(std::net::IpAddr::from(ip)));
        }
    } else if ok && r.operation == CRED_FETCH {
        // Received plaintext only: the key id and token. The key stays sealed.
        // SAFETY: the provider set the pinned extension's success.
        let fetched = unsafe {
            (*r.path.cast::<hirsel_rt_host::cred::CredRequest>())
                .fetched
                .as_ref()
        };
        let fetched = fetched.unwrap();
        put_varint(&mut out.payload, fetched.key_id.len() as u64);
        out.payload.extend_from_slice(&fetched.key_id);
        put_varint(&mut out.payload, fetched.token.len() as u64);
        out.payload.extend_from_slice(&fetched.token);
        out.payload
            .extend_from_slice(&fetched.expires_ns.to_le_bytes());
    } else if ok && matches!(r.operation, TLS_CONNECT | TLS_CONNECT_PROFILED) {
        // SAFETY: the handshake pins both outputs through delivery.
        unsafe {
            let tls = &*r.path.cast::<hirsel_rt_host::tls::TlsRequest>();
            if r.operation == TLS_CONNECT_PROFILED {
                out.payload.extend_from_slice(&tls.receipt.encode());
            }
            let protocol = buffer_bytes(&*tls.protocol_out);
            let binding = tls.binding();
            let binding = binding.bytes();
            out.payload.push(protocol.len() as u8);
            out.payload.extend_from_slice(protocol);
            out.payload.extend_from_slice(&*tls.peer_out);
            out.payload.push(binding.len() as u8);
            out.payload.extend_from_slice(binding);
        }
    } else if ok && r.operation == TLS_HELLO {
        // SAFETY: the hello pins its name buffer and state through delivery.
        unsafe {
            let hello = &*r.path.cast::<hirsel_rt_host::tls_server::HelloRequest>();
            let name = buffer_bytes(&*hello.name_out);
            out.payload.push(name.len() as u8);
            out.payload.extend_from_slice(name);
            let state = &*hello.state.cast::<hirsel_rt_host::tls_server::HelloState>();
            out.payload.extend_from_slice(&state.offers);
        }
    } else if ok && matches!(r.operation, TLS_ACCEPT | TLS_ACCEPT_PROFILED) {
        // SAFETY: the handshake pins its protocol slot and, verified, its
        // name and peer outputs through delivery.
        unsafe {
            let tls = &*r
                .path
                .cast::<hirsel_rt_host::tls_server::TlsAcceptRequest>();
            if r.operation == TLS_ACCEPT_PROFILED {
                out.payload.extend_from_slice(&tls.receipt.encode());
            }
            out.payload.push((*tls.protocol_out).wrapping_add(1) as u8);
            if tls.verifies() {
                let name = buffer_bytes(&*tls.name_out);
                out.payload.push(name.len() as u8);
                out.payload.extend_from_slice(name);
                out.payload.extend_from_slice(&*tls.peer_out);
            }
        }
    } else if r.operation == MEDIA_CAPTURE && o.error == (IoError { tag: 5, code: 1 }) {
        put_varint(&mut out.payload, o.written);
    } else if ok
        && carries_payload(r.operation)
        && r.buffer.len.saturating_sub(before) > 256
        && order_only()
    {
        // Order-only mode (not replayable): a payload over
        // 256 bytes is recorded as its length only (`value`), no bytes, no digest.
        TAPE_COUNTS[3].fetch_add(
            (r.buffer.len - before) as u64,
            std::sync::atomic::Ordering::Relaxed,
        );
    } else if ok && carries_payload(r.operation) && r.buffer.len > before {
        // SAFETY: source initialized these bytes in the request's spare carrier.
        out.payload =
            unsafe { std::slice::from_raw_parts(r.buffer.data.add(before), r.buffer.len - before) }
                .to_vec();
        TAPE_COUNTS[2].fetch_add(
            out.payload.len() as u64,
            std::sync::atomic::Ordering::Relaxed,
        );
    }
    if r.operation == NEXT_ENTRIES {
        out.written = Some(out.payload.len() as u64);
    }
    (
        out,
        answer,
        Delivery {
            inner,
            outcome: o,
            created,
            refused: false,
        },
    )
}

/// Store a pending source delivery only when the source's own `deliver` is not
/// the no-op stub: otherwise `answer` is already the final outcome.
pub(super) fn record_delivery(cell: &Cell, s: &mut State, key: usize, delivery: Delivery) {
    const NOOP_DELIVER: unsafe extern "C" fn(*mut u8, *mut Request, Outcome) -> Outcome =
        hirsel_rt_host::provider::deliver;
    if ptr::fn_addr_eq(delivery.inner.provider.deliver, NOOP_DELIVER) {
        return;
    }
    if s.delivering.insert(key, delivery).is_none() {
        cell.delivering
            .fetch_add(1, std::sync::atomic::Ordering::Release);
    }
}

/// Record runs the source's own deliver on the source's outcome, then maps a
/// handle it created to the substitute's; Replay delivers what it answered.
pub(super) unsafe extern "C" fn deliver(
    state: *mut u8,
    r: *mut Request,
    outcome: Outcome,
) -> Outcome {
    let cell = cell_of(state);
    let pending = if cell.delivering.load(std::sync::atomic::Ordering::Acquire) == 0 {
        None
    } else {
        let mut s = cell.lock();
        let entry = s.delivering.remove(&(r as usize));
        if entry.is_some() {
            cell.delivering
                .fetch_sub(1, std::sync::atomic::Ordering::Relaxed);
        }
        entry
    };
    let Some(d) = pending else {
        // SAFETY: delivery runs in the task and pins the request.
        if outcome.status == Outcome::CANCELLED.status
            && unsafe {
                (*r).operation == PORT_NEXT
                    || dir_grants::mounts::recorded_dir(&cell.provider, (*r).handle)
            }
        {
            return unsafe { crate::provide::deliver_cancel(r, outcome) };
        }
        return outcome;
    };
    // SAFETY: the source's deliver with its own handle, in the task.
    unsafe {
        let h = (*r).handle;
        (*r).handle = source_handle(&*r, d.inner);
        let mut o = (d.inner.provider.deliver)(d.inner.provider.state, r, d.outcome);
        (*r).handle = h;
        if d.refused {
            return outcome;
        }
        if let Some(created) = d.created {
            o.value = created;
        }
        o
    }
}
