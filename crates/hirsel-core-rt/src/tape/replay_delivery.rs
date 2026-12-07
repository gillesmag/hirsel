#[path = "outputs.rs"]
pub(super) mod outputs;
use super::*;

#[derive(Clone, Copy)]
pub(super) struct ReadSpace {
    recorded: [u64; 2],
    replaying: [u64; 2],
    at: u64,
}

impl ReadSpace {
    pub(super) fn for_issue(
        recorded: Option<[u64; 2]>,
        replaying: Option<[u64; 2]>,
        at: u64,
    ) -> Result<Option<Self>, Fault> {
        match (recorded, replaying) {
            (None, None) => Ok(None),
            (Some(recorded), Some(replaying)) => Ok(Some(Self {
                recorded,
                replaying,
                at,
            })),
            _ => Err(Fault::Corrupt),
        }
    }

    fn require(self, sizes: [u64; 2]) -> Result<(), Fault> {
        if sizes
            .into_iter()
            .zip(self.recorded)
            .any(|(n, spare)| n > spare)
        {
            return Err(Fault::Corrupt);
        }
        if sizes
            .into_iter()
            .zip(self.replaying)
            .any(|(n, spare)| n > spare)
        {
            return Err(Fault::Diverged(Divergence {
                at: self.at,
                kind: Mismatch::Arg,
            }));
        }
        Ok(())
    }
}

#[expect(
    clippy::unwrap_used,
    reason = "a delivery payload starts with its flag"
)]
pub(super) unsafe fn replay_out(
    live: &mut Live,
    generation: u32,
    op: u8,
    object: u64,
    r: &mut Request,
    out: Out,
    space: Option<ReadSpace>,
) -> Result<Outcome, Fault> {
    if op == PORT_NEXT && out.written.is_some_and(|w| w != 0) {
        return dir_calls::replay_taken(live, generation, object, out);
    }
    let before = r.buffer.len;
    let unix_reply = UnixOperation::describe(op).map(|op| op.reply);
    if let Some(reply) = unix_reply {
        unix::delivery(
            r,
            reply,
            &out,
            live.objects.len() as u64,
            space.map(|room| room.recorded[0]),
        )?;
        if out.status == Status::Ok && reply == UnixReply::Packet {
            let written = out.written.ok_or(Fault::Corrupt)?;
            space.ok_or(Fault::Corrupt)?.require([written, 0])?;
        }
    }
    if op == CLOSE && r.mode & !3 == hirsel_rt_host::net::SOCKET_CLOSE {
        let ordinal = object as usize;
        let part = 1 << (r.mode & 3);
        let resource = live
            .typed_resources
            .get_mut(&ordinal)
            .ok_or(Fault::Corrupt)?;
        if out != Out::default()
            || resource.kind == ResourceKind::Proc
            || resource.parts & part == 0
        {
            return Err(Fault::Corrupt);
        }
        resource.parts &= !part;
        let closed = resource.parts == 0;
        if closed {
            live.typed_resources.remove(&ordinal);
        }
        return Ok(Outcome {
            value: u64::from(closed),
            ..Outcome::default()
        });
    }
    let mut spawn_pipes = [0; 3];
    if matches!(op, EXEC_SPAWN | EXEC_WAIT | EXEC_SIGNAL | EXEC_RESIZE) {
        if op != EXEC_SPAWN
            && live
                .typed_resources
                .get(&(object as usize))
                .is_none_or(|r| r.kind != ResourceKind::Proc)
        {
            return Err(Fault::Corrupt);
        }
        spawn_pipes = exec::delivery(r, &out, live.objects.len() as u64)?;
    }
    if op == CLOSE && r.mode == hirsel_rt_host::exec_runtime::PROC_CLOSE {
        if out != Out::default()
            || live
                .typed_resources
                .get(&(object as usize))
                .is_none_or(|r| r.kind != ResourceKind::Proc)
        {
            return Err(Fault::Corrupt);
        }
        live.typed_resources.remove(&(object as usize));
        return Ok(Outcome::default());
    }
    if op == CLOSE && r.mode == hirsel_rt_host::udp_net::record::CLOSE_MODE {
        if out != Out::default()
            || live
                .typed_resources
                .remove(&(object as usize))
                .is_none_or(|r| r.kind != ResourceKind::Udp)
        {
            return Err(Fault::Corrupt);
        }
        live.close_udp_pool(object)?;
        return Ok(Outcome::default());
    }
    let (tag, code) = out.status.error();
    let mut o = Outcome {
        value: out.value,
        error: IoError {
            tag,
            code: u32::try_from(code).map_err(|_| Fault::Corrupt)?,
        },
        written: out.written.unwrap_or(0),
        status: 0,
        kind: 0,
    };
    match out.status {
        Status::Ok => {}
        Status::Error { tag, .. } if tag != 0 => {}
        Status::Aborted
            if matches!(op, STOPPED | PORT_NEXT)
                || live.takes.dir_objects.contains(&(object as usize)) =>
        {
            o.status = Outcome::CANCELLED.status;
        }
        Status::Aborted | Status::TimedOut => {
            let aborted = out.status == Status::Aborted;
            if matches!(op, EXEC_WAIT | EXEC_SIGNAL | EXEC_RESIZE) {
                o.error.tag = if aborted { 3 } else { 2 };
            } else if waiting_io(op) {
                o.error.tag = if aborted { 7 } else { 6 };
            }
        }
        Status::Error { .. } => return Err(Fault::Corrupt),
    }
    let ok = out.status == Status::Ok;
    if udp_operation(op) {
        if !hirsel_rt_host::udp_net::record::creates(op)
            && live
                .typed_resources
                .get(&(object as usize))
                .is_none_or(|r| r.kind != ResourceKind::Udp)
        {
            return Err(Fault::Corrupt);
        }
        if matches!(op, UDP_RECV | UDP_TRY_RECV) && ok {
            space
                .ok_or(Fault::Corrupt)?
                .require([out.written.ok_or(Fault::Corrupt)?, out.value])?;
        }
        // SAFETY: the UDP adapter holds the pinned request and validates every output.
        let count = unsafe {
            hirsel_rt_host::udp_net::record::replay(
                r,
                &out,
                live.objects.len() as u64 + 1,
                space.map(|n| n.recorded),
            )
        }
        .map_err(|_| Fault::Corrupt)?;
        if count != 0 {
            let mut handles = Vec::new();
            for _ in 0..count {
                live.objects.push(Object {
                    inner: None,
                    open_resource: false,
                });
                handles.push(handle(generation, live.objects.len()));
                live.typed_resources
                    .insert(live.objects.len(), Resource::new(ResourceKind::Udp, 0));
            }
            // SAFETY: every handle's ordinal passed validation before allocation.
            unsafe { hirsel_rt_host::udp_net::record::replay_handles(r, handles) };
        }
        return Ok(o);
    }
    if clock(op) {
        let prev = live.clocks.get(&(op, object)).copied().unwrap_or(0);
        o.value = prev.wrapping_add(unzz(out.value) as u64);
        live.clocks.insert((op, object), o.value);
    }
    let unix_kind = unix_reply.and_then(unix::kind);
    let created = ok && (creates_object(op) || unix_kind.is_some());
    if created {
        if out.value != live.objects.len() as u64 + 1 {
            return Err(Fault::Corrupt);
        }
        live.objects.push(Object {
            inner: None,
            open_resource: false,
        });
        o.value = handle(generation, live.objects.len());
        dir_grants::derived(live, object as usize, live.objects.len());
        super::units::item_grants::derived_dir(live, op, object as usize, live.objects.len());
        if let Some(kind) = unix_kind {
            live.typed_resources
                .insert(ordinal_of(o.value), Resource::new(kind, 0));
        }
    }
    if ok && op == EXEC_SPAWN {
        live.typed_resources
            .insert(live.objects.len(), Resource::new(ResourceKind::Proc, 0));
        // SAFETY: every ordinal and the whole pipe plan passed delivery validation.
        let call = unsafe {
            &mut (*r
                .path
                .cast_mut()
                .cast::<hirsel_rt_host::exec_runtime::Call<hirsel_rt_host::exec_runtime::SpawnCall>>())
            .data
        };
        for (i, pipe) in spawn_pipes.into_iter().enumerate() {
            if pipe == 0 {
                continue;
            }
            let part = if i == 0 { 2 } else { 1 };
            live.objects.push(Object {
                inner: None,
                open_resource: false,
            });
            live.typed_resources
                .insert(pipe as usize, Resource::new(ResourceKind::Pipe, part));
            call.pipes[i] = (pipe << 2) | u64::from(part);
        }
    }
    if matches!(op, EXEC_SPAWN | EXEC_WAIT | EXEC_SIGNAL | EXEC_RESIZE) {
        return Ok(o);
    }
    if unix_reply == Some(UnixReply::Packet) {
        if ok {
            let (flag, bytes) = out.payload.split_first().unwrap();
            if !bytes.is_empty() {
                // SAFETY: Unix delivery validation proved the byte count fits.
                unsafe {
                    ptr::copy_nonoverlapping(
                        bytes.as_ptr(),
                        r.buffer.data.add(r.buffer.len),
                        bytes.len(),
                    )
                };
                r.buffer.len += bytes.len();
            }
            o.kind = *flag;
        }
        return Ok(o);
    }
    if matches!(op, LISTEN | ACCEPT | LOCAL_ADDR | PEER_ADDR) {
        if ok {
            // SAFETY: this request pins the writable address through delivery.
            let network = unsafe {
                &mut *r
                    .path
                    .cast_mut()
                    .cast::<hirsel_rt_host::net::NetworkRequest>()
            };
            let mut bytes = Cursor::new(&out.payload);
            let actual = hirsel_rt_host::net::Address {
                family: bytes.u8()?,
                hi: u64::from_le_bytes(bytes.fixed()?),
                lo: u64::from_le_bytes(bytes.fixed()?),
                port: u16::from_le_bytes(bytes.fixed()?),
            };
            if op == LISTEN {
                let rules = *live
                    .replay_net_rules
                    .get(&(object as usize))
                    .ok_or(Fault::Corrupt)?;
                if actual.port == 0
                    || !unsafe {
                        hirsel_rt_host::net::permits_address(
                            rules,
                            &actual,
                            hirsel_core_net::AddressDirection::Listen,
                        )
                    }
                {
                    return Err(Fault::Corrupt);
                }
            }
            network.address = actual;
        }
    } else if matches!(op, STAT | STAT_FILE) {
        if ok {
            let &[kind, words @ ..] =
                <&[u8; 17]>::try_from(out.payload.as_slice()).map_err(|_| Fault::Corrupt)?;
            let (time, inode) = words.split_at(8);
            let inode = u64::from_le_bytes(inode.try_into().map_err(|_| Fault::Corrupt)?);
            // SAFETY: the STAT request pins its writable result carrier.
            if kind > 3 || !unsafe { r.write_stat_inode(inode) } {
                return Err(Fault::Corrupt);
            }
            o.kind = kind;
            o.written = u64::from_le_bytes(time.try_into().map_err(|_| Fault::Corrupt)?);
        } else if !out.payload.is_empty() {
            return Err(Fault::Corrupt);
        }
    } else if op == TLS_CONNECT {
        if ok {
            let (protocol, digest, binding) = tls_connect_payload(&out.payload)?;
            // SAFETY: TLS_CONNECT pins the offer and its output buffers.
            unsafe {
                let tls = &*r.path.cast::<hirsel_rt_host::tls::TlsRequest>();
                let buffer = &mut *tls.protocol_out;
                if protocol.len() > buffer.capacity
                    || (!protocol.is_empty() && !tls.offers(protocol))
                {
                    return Err(Fault::Corrupt);
                }
                if !protocol.is_empty() {
                    ptr::copy_nonoverlapping(protocol.as_ptr(), buffer.data, protocol.len());
                }
                buffer.len = protocol.len();
                *tls.peer_out = *digest;
                *tls.binding_out =
                    hirsel_core_net::scram::Binding::from_bytes(binding).ok_or(Fault::Corrupt)?;
            }
        }
    } else if op == TLS_HELLO {
        if ok {
            let (name, offers) =
                hirsel_tape_format::tls_hello_payload(&out.payload).map_err(|_| Fault::Corrupt)?;
            // SAFETY: TLS_HELLO pins its 253-byte name buffer and its state
            // through delivery.
            unsafe {
                let hello = &*r.path.cast::<hirsel_rt_host::tls_server::HelloRequest>();
                let buffer = &mut *hello.name_out;
                if name.len() > buffer.capacity {
                    return Err(Fault::Corrupt);
                }
                ptr::copy_nonoverlapping(name.as_ptr(), buffer.data, name.len());
                buffer.len = name.len();
                let state = &mut *hello.state.cast::<hirsel_rt_host::tls_server::HelloState>();
                state.offers = offers.to_vec();
            }
        }
    } else if op == TLS_ACCEPT {
        if ok {
            let (chosen, client) =
                hirsel_tape_format::tls_accept_payload(&out.payload).map_err(|_| Fault::Corrupt)?;
            // SAFETY: TLS_ACCEPT pins its list and protocol slot through delivery.
            unsafe {
                let tls = &*r
                    .path
                    .cast::<hirsel_rt_host::tls_server::TlsAcceptRequest>();
                let count = tls.protocol_count();
                *tls.protocol_out = match chosen {
                    None => u64::MAX,
                    Some(index) if u64::from(index) < count => u64::from(index),
                    Some(_) => return Err(Fault::Corrupt),
                };
                // Replay binds the recorded client name without a handshake.
                match client {
                    Some((name, peer)) if tls.verifies() => {
                        let printed = hirsel_core_net::tls::verification_name(name)
                            .map(|parsed| parsed.text());
                        if printed.as_deref().map(str::as_bytes) != Some(name) {
                            return Err(Fault::Corrupt);
                        }
                        tls.deliver_client(name, peer);
                    }
                    None if !tls.verifies() => {}
                    _ => return Err(Fault::Corrupt),
                }
            }
        }
    } else if op == RESOLVE {
        if ok {
            let count = usize::try_from(out.value).map_err(|_| Fault::Corrupt)?;
            if count.checked_mul(hirsel_core_net::IP_RECORD_LEN) != Some(out.payload.len()) {
                return Err(Fault::Corrupt);
            }
            space.ok_or(Fault::Corrupt)?.require([out.value, 0])?;
            let addresses = hirsel_core_net::ip_records(&out.payload).ok_or(Fault::Corrupt)?;
            // SAFETY: RESOLVE pins the list with at least count spare slots.
            unsafe { hirsel_rt_host::resolve::append(&mut r.buffer, &addresses) };
        }
    } else if op == MEDIA_AGREEMENT {
        o.written = live.schedule.events;
    } else if op == MEDIA_CAPTURE {
        // SAFETY: the operation pins its descriptor and its output carrier.
        if !unsafe { hirsel_rt_host::secret::capture::valid(r, &out, live.schedule.events) } {
            return Err(Fault::Corrupt);
        }
        if let Some(available) = hirsel_rt_host::secret::capture::import_capacity(&out) {
            o.written = available;
        } else {
            space
                .ok_or(Fault::Corrupt)?
                .require([out.payload.len() as u64, 0])?;
            if !out.payload.is_empty() {
                // SAFETY: the validated public payload fits the pinned carrier.
                unsafe { hirsel_rt_host::secret::key_share::append(&mut r.buffer, &out.payload) };
            }
        }
    } else if op == MEDIA_KEY_SHARE {
        let call = unsafe {
            &*r.path
                .cast::<hirsel_rt_host::secret::key_share::Generation>()
        };
        if !ok || out.value != live.schedule.events || out.payload.len() != call.group.public_len()
        {
            return Err(Fault::Corrupt);
        }
        space
            .ok_or(Fault::Corrupt)?
            .require([out.payload.len() as u64, 0])?;
        // SAFETY: the group fixes the public key size and payload fits the writable spare.
        unsafe { hirsel_rt_host::secret::key_share::append(&mut r.buffer, &out.payload) };
    } else if op == MEDIA_SIGN_KEY {
        let call = unsafe {
            &*r.path
                .cast::<hirsel_rt_host::secret::sign_generation::Generation>()
        };
        let public = out.payload.as_slice();
        // A seed of the wrong length is refused only at delivery.
        if !ok && r.mode == hirsel_rt_host::secret::sign_generation::SEED_MODE {
            if out.status != (Status::Error { tag: 2, code: 0 })
                || out.value != 0
                || !public.is_empty()
            {
                return Err(Fault::Corrupt);
            }
        } else if !ok
            || out.value != live.schedule.events
            || Some(public.len()) != hirsel_core_net::sign_key::public_len(call.alg)
            || call.alg == hirsel_core_net::key_wrap::SignAlg::P256 && public[0] != 4
        {
            return Err(Fault::Corrupt);
        } else {
            space
                .ok_or(Fault::Corrupt)?
                .require([public.len() as u64, 0])?;
            // SAFETY: the delivery has the algorithm's public size and fits the writable spare.
            unsafe {
                hirsel_rt_host::secret::sign_generation::append_public(&mut r.buffer, public)
            };
        }
    } else if op == SECRET_KDF {
        if ok {
            if out.value != live.schedule.events {
                return Err(Fault::Corrupt);
            }
        } else if !matches!(
            r.mode,
            hirsel_rt_host::secret::kdf::ARGON2ID_MODE
                | hirsel_rt_host::secret::kdf::BASE64_MODE
                | hirsel_rt_host::secret::kdf::TLS13_MODE
        ) || out.status != (Status::Error { tag: 1, code: 0 })
            || out.value != 0
        {
            return Err(Fault::Corrupt);
        }
    } else if op == STDIN_SECRET && ok {
        // The designation is the delivery's position; the line stays unread.
        if out.value != live.schedule.events {
            return Err(Fault::Corrupt);
        }
    } else if op == CRED_FETCH && ok {
        if out.value != live.schedule.events {
            return Err(Fault::Corrupt);
        }
        let mut c = Cursor::new(&out.payload);
        let key_id = c.bytes().map_err(|_| Fault::Corrupt)?;
        let token = c.bytes().map_err(|_| Fault::Corrupt)?;
        let expires_ns = u64::from_le_bytes(c.fixed().map_err(|_| Fault::Corrupt)?);
        if !c.done() {
            return Err(Fault::Corrupt);
        }
        space
            .ok_or(Fault::Corrupt)?
            .require([key_id.len() as u64, token.len() as u64])?;
        // SAFETY: CRED_FETCH pins its adapter extension through delivery.
        let cred = unsafe {
            &mut *r
                .path
                .cast_mut()
                .cast::<hirsel_rt_host::cred::CredRequest>()
        };
        cred.fetched = Some(hirsel_rt_host::cred::Fetched {
            key_id: key_id.to_vec().into(),
            token: token.to_vec().into(),
            secret: None,
            expires_ns,
        });
    } else if op == SECRET_MAC
        && (hirsel_rt_host::secret::key::is_key_mode(r.mode)
            || hirsel_rt_host::secret::redact::is_redact_mode(r.mode))
    {
        // Key operations and redactions record appended bytes, or just an
        // outcome for unwrap and for a redactor's added secret.
        let produced = !matches!(
            r.mode,
            hirsel_rt_host::secret::key::KEY_UNWRAP | hirsel_rt_host::secret::redact::REDACT_ADD
        );
        if if ok {
            !produced && (out.value != 0 || !out.payload.is_empty())
                || produced && out.value != out.payload.len() as u64
        } else {
            !(1..=4).contains(&out.status.error().0) || !out.payload.is_empty()
        } {
            return Err(Fault::Corrupt);
        }
        if out.status.error().0 == 4 {
            o.written = space.ok_or(Fault::Corrupt)?.recorded[0];
        }
        if ok && produced {
            space.ok_or(Fault::Corrupt)?.require([out.value, 0])?;
            if !out.payload.is_empty() {
                // SAFETY: the nonempty payload fits the carrier's spare capacity.
                unsafe {
                    ptr::copy_nonoverlapping(
                        out.payload.as_ptr(),
                        r.buffer.data.add(r.buffer.len),
                        out.payload.len(),
                    );
                }
                r.buffer.len += out.payload.len();
            }
        }
    } else if op == SECRET_MAC {
        // A signing adapter pins an inline destination of exactly the tag length.
        // A verification adapter supplies an empty output carrier.
        let tag_len = r.buffer.capacity;
        if !ok {
            if !(hirsel_rt_host::secret::is_jws_mac_mode(r.mode)
                && out.status
                    == (Status::Error {
                        tag: hirsel_rt_host::secret::SHORT_JWS_KEY,
                        code: 0,
                    })
                && out.value == 0
                && out.payload.is_empty())
            {
                return Err(Fault::Corrupt);
            }
        } else if tag_len != 0 {
            if out.value != 0 || out.payload.len() != tag_len {
                return Err(Fault::Corrupt);
            }
            // SAFETY: the validated payload fits the adapter's pinned destination.
            unsafe { ptr::copy_nonoverlapping(out.payload.as_ptr(), r.buffer.data, tag_len) };
            r.buffer.len = tag_len;
        } else if out.value > 1 || !out.payload.is_empty() {
            return Err(Fault::Corrupt);
        }
    } else if carries_payload(op) {
        if op == RANDOM
            && ok
            && out.payload.len() as u64 != space.ok_or(Fault::Corrupt)?.recorded[0]
        {
            return Err(Fault::Corrupt);
        }
        if op == NEXT_ENTRIES
            && (!valid_entries(&out.payload, out.value) || (!ok && !out.payload.is_empty()))
        {
            return Err(Fault::Corrupt);
        }
        if op == NEXT_ENTRIES {
            // The tape uses the byte extent to join continuation frames.
            o.written = 0;
        }
        if op == READ_AT && !ok && !out.payload.is_empty() {
            return Err(Fault::Corrupt);
        }
        if let Some(space) = space {
            space.require([out.payload.len() as u64, 0])?;
        } else if out.payload.len() > r.buffer.capacity.saturating_sub(r.buffer.len) {
            return Err(Fault::Corrupt);
        }
        if !out.payload.is_empty() {
            // SAFETY: the payload fits the carrier's spare capacity.
            unsafe {
                ptr::copy_nonoverlapping(
                    out.payload.as_ptr(),
                    r.buffer.data.add(r.buffer.len),
                    out.payload.len(),
                );
            }
            r.buffer.len += out.payload.len();
        }
    } else if op == WRITE_AT {
        let written = out.written.ok_or(Fault::Corrupt)?;
        if written > r.buffer.len as u64 || (ok && written != r.buffer.len as u64) {
            return Err(Fault::Corrupt);
        }
    } else if op == RECV_READY {
        // Readiness carries no count: only its status and error.
        if out.value != 0 {
            return Err(Fault::Corrupt);
        }
    } else if op == SEND_SECRET {
        if out.value != 0 {
            return Err(Fault::Corrupt);
        }
    } else if op == SCRAM_VERIFY {
        if !ok || out.value > 1 {
            return Err(Fault::Corrupt);
        }
    } else if op == SEND_PAIR && ok {
        // SAFETY: the send adapter pins the tail carrier through delivery.
        let tail = unsafe { &*(*r.path.cast::<hirsel_rt_host::net::NetworkRequest>()).send_tail };
        if out.value > (r.buffer.len as u64).saturating_add(tail.len as u64) {
            return Err(Fault::Corrupt);
        }
    }
    let count = match op {
        STDOUT | STDERR => {
            let n = out.written.and_then(|w| usize::try_from(w).ok());
            let n = n.ok_or(Fault::Corrupt)?;
            if n > r.buffer.len || (ok && n != r.buffer.len) {
                return Err(Fault::Corrupt);
            }
            n
        }
        SEND_PAIR if ok => usize::try_from(out.value).map_err(|_| Fault::Corrupt)?,
        _ => 0,
    };
    if count != 0 {
        // SAFETY: the adapter pins the carriers through delivery; bounds were checked above.
        unsafe { outputs::delivered(live, r, object, count) };
    }
    super::units::crossing::delivered(live, r, before, created, o.error.tag);
    Ok(o)
}

/// Refuse malformed record streams before they reach a caller's Bytes carrier.
fn valid_entries(mut bytes: &[u8], count: u64) -> bool {
    let mut records = 0;
    while let Some(([kind, lo, hi], rest)) = bytes.split_first_chunk::<3>() {
        let n = u16::from_le_bytes([*lo, *hi]) as usize;
        if *kind > 3 || !(1..=hirsel_core_ids::dir_port::ENTRY_NAME_MAX).contains(&n) {
            return false;
        }
        let Some((name, tail)) = rest.split_at_checked(n) else {
            return false;
        };
        if matches!(name, b"." | b"..") || name.iter().any(|&b| b == 0 || b == b'/') {
            return false;
        }
        bytes = tail;
        records += 1;
    }
    bytes.is_empty() && records == count
}
