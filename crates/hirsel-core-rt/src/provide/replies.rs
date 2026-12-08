use super::*;

/// Whether a reply variant answers the call's operation (core.md, Handles).
#[expect(clippy::unreachable, reason = "Exec replies use their own matrix")]
pub(super) fn answers(vocab: Vocab, op: u64, reply: u64) -> bool {
    match vocab {
        Vocab::Exec => unreachable!("Exec replies use their own matrix"),
        Vocab::Stream => matches!(reply, R_DONE | R_WRITE_FAILED),
        Vocab::Dir => hirsel_core_ids::dir_port::answers(op, reply),
        Vocab::Net => {
            (reply == R_FAILED && op != NET_RELEASED)
                || match op {
                    NET_CONNECT | NET_ACCEPT => reply == R_SOCKET,
                    NET_LISTEN => reply == R_LISTENER,
                    NET_RESOLVE | NET_RECV | NET_SEND => reply == R_COUNT,
                    NET_HANDSHAKE | NET_PRESENT => reply == R_SECURED,
                    NET_HELLO => reply == R_COUNT,
                    NET_SERVE => reply == R_ACCEPTED,
                    NET_VERIFY => reply == R_SECURED,
                    NET_SEND_SECRET | NET_READY => reply == R_DONE,
                    NET_LOCAL_ADDR | NET_PEER_ADDR => reply == R_ADDRESS,
                    _ => false,
                }
        }
    }
}

/// The caller's outcome for a reply that answers its call, or None when the
/// reply breaks the port's rules (the server fails).
pub(super) fn answer(
    p: &Port,
    call: &PortCall,
    unix: Option<u64>,
    tag: u64,
    w: [u64; 6],
) -> Option<Outcome> {
    let op = call.words[0];
    if p.vocab == Vocab::Net && udp::operation(op) {
        return udp::answer(p, call, tag, w);
    }
    if p.vocab == Vocab::Exec {
        let [value, error, code, written] =
            exec::answer(&call.words, call.staged.len() as u64, tag, &w, |id| {
                p.handles.contains_key(&id)
            })?;
        return Some(Outcome {
            value,
            error: IoError {
                tag: error as u8,
                code: code as u32,
            },
            written,
            ..Outcome::default()
        });
    }
    if !unix.map_or_else(
        || answers(p.vocab, op, tag),
        |reply| tag == reply || tag == R_FAILED,
    ) {
        return None;
    }
    if (p.vocab, op, tag) == (Vocab::Dir, DirOp::Mkstemp.word(), R_FILE)
        && !hirsel_core_ids::host_op::valid_temp_suffix(&call.staged)
    {
        return None;
    }
    let io = |tag, code| net::reply_error(p.vocab, call, tag, code);
    let mut out = Outcome::default();
    match tag {
        R_DONE => {
            out.written = match (p.vocab, op) {
                (Vocab::Stream, _) => call.words[1],
                (Vocab::Dir, op) if op == DirOp::Write.word() => call.words[2],
                (Vocab::Dir, op) if op == DirOp::WriteAt.word() => call.words[3],
                _ => 0,
            }
        }
        R_FAILED => out.error = io(w[0], w[1])?,
        R_WRITE_FAILED => {
            let len = if p.vocab == Vocab::Dir && op == DirOp::WriteAt.word() {
                call.words[3]
            } else {
                call.words[2 - (p.vocab == Vocab::Stream) as usize]
            };
            if w[0] > len {
                return None;
            }
            out.error = io(w[1], w[2])?;
            out.written = w[0];
        }
        R_COUNT if p.vocab == Vocab::Net && op == NET_SEND => {
            // A send's count is at most the bytes it offered.
            if w[0] > call.words[2] + call.words[3] {
                return None;
            }
            out.value = w[0];
        }
        R_COUNT if p.vocab == Vocab::Net && op == NET_RESOLVE => {
            // A resolve's count is its staged records, each well formed and
            // distinct (NOTES 34).
            let records = hirsel_core_net::ip_records(&call.staged)?;
            if w[0] != records.len() as u64 {
                return None;
            }
            out.value = w[0];
        }
        R_COUNT if p.vocab == Vocab::Net && op == NET_HELLO => {
            // The staged server name, as `tls.hello` would hand it out, then
            // the ALPN offers in wire form. The count is the name's length.
            let (name, offers) = call.staged.split_at_checked(usize::try_from(w[0]).ok()?)?;
            if !hirsel_core_net::tls::hello_name(name)
                || hirsel_core_net::tls::alpn_offers(offers).is_none()
            {
                return None;
            }
            out.value = w[0];
        }
        R_COUNT => {
            // A read's count is the bytes it staged; a listing's, its entries.
            if !(p.vocab == Vocab::Dir && op == DirOp::NextEntries.word())
                && w[0] != call.staged.len() as u64
            {
                return None;
            }
            out.value = w[0];
        }
        hirsel_core_ids::dir_port::reply::ZERO_EXTENSION
        | hirsel_core_ids::dir_port::reply::WINDOWS_BACKED
            if p.vocab == Vocab::Dir =>
        {
            out.value = u64::from(w[0] != 0)
        }
        R_SOCKET | R_LISTENER | R_ADDRESS => {
            let v4 = w[1] == 0 && w[2] == 0 && w[3] <= u64::from(u32::MAX);
            if !(v4 || w[1] == 1) || w[4] > 0xffff {
                return None;
            }
            if tag == R_LISTENER && call.words[8] != 0 && w[1..5] != call.words[1..5] {
                return None;
            }
            if tag != R_ADDRESS {
                if w[0] == 0 || p.handles.contains_key(&w[0]) {
                    return None;
                }
                out.value = w[0];
            }
        }
        R_SECURED => {
            // Some(i) names one of the offered protocols; None is (0, 0).
            // SAFETY: the call is unsettled, so its caller's request is pinned.
            let offered = alpn_count(unsafe { field_bytes(p.vocab, call, 2) });
            if !matches!((w[0], w[1]), (0, 0)) && !(w[0] == 1 && w[1] < offered) {
                return None;
            }
            // A verified client's name is the server's to stage, and must be
            // one the virtual Net's TlsClient rules cover (TLS-9).
            // SAFETY: as above.
            if p.vocab == Vocab::Net
                && op == NET_VERIFY
                && !unsafe {
                    (*(*call.request)
                        .path
                        .cast::<hirsel_rt_host::tls_server::TlsAcceptRequest>())
                    .client_covers(if call.words[6] != 0 {
                        call.staged
                            .get(hirsel_core_net::tls::negotiation::Negotiation::SIZE..)?
                    } else {
                        &call.staged
                    })
                }
            {
                return None;
            }
            // SAFETY: as above.
            out.value = unsafe { (*call.request).handle };
        }
        R_ACCEPTED if p.vocab == Vocab::Net => {
            // Some(i) names one of the server's protocols; None is (0, 0).
            // SAFETY: the call is unsettled, so its caller's request is pinned.
            let offered = alpn_count(unsafe { field_bytes(p.vocab, call, 2) });
            if !matches!((w[0], w[1]), (0, 0)) && !(w[0] == 1 && w[1] < offered) {
                return None;
            }
            // SAFETY: as above.
            out.value = unsafe { (*call.request).handle };
        }
        R_PACKET => {
            let room = call.words[2];
            if w[1] != u64::from(w[0] > room) || w[0].min(room) != call.staged.len() as u64 {
                return None;
            }
            out.value = w[0];
            out.written = call.staged.len() as u64;
            out.kind = w[1] as u8;
        }
        R_LOCKED => out.value = (w[0] != 0) as u64,
        R_STAT => {
            // SAFETY: the live STAT call pins the caller's writable result carrier.
            if !unsafe { (*call.request).write_stat_inode(w[3]) } {
                return None;
            }
            out.kind = w[0].min(3) as u8;
            out.value = w[1];
            out.written = w[2];
        }
        _ => {
            // A new object: never the root, never an id already in use.
            if w[0] == 0 || p.handles.contains_key(&w[0]) {
                return None;
            }
            out.value = w[0];
        }
    }
    Some(out)
}

/// A Unix socket reply's word and the handle kind it creates.
pub(super) fn unix_reply(reply: UnixReply) -> (u64, Option<Kind>) {
    match reply {
        UnixReply::Created(UnixHandle::Stream) => (R_UNIX_SOCKET, Some(Kind::Socket)),
        UnixReply::Created(UnixHandle::Listener) => (R_UNIX_LISTENING, Some(Kind::UnixListener)),
        UnixReply::Created(UnixHandle::Datagram) => (R_DATAGRAM, Some(Kind::Datagram)),
        UnixReply::Done => (R_DONE, None),
        UnixReply::Packet => (R_PACKET, None),
    }
}

/// The entries of ALPN wire bytes, each a length byte then its protocol.
fn alpn_count(mut wire: &[u8]) -> u64 {
    let mut count = 0;
    while let Some((&len, rest)) = wire.split_first() {
        wire = rest.get(usize::from(len)..).unwrap_or_default();
        count += 1;
    }
    count
}
