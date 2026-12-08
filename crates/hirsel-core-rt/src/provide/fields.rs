//! The data fields an unsettled call's request holds.
use super::*;

/// Dir payload fields 1 and 2, in delivery order.
///
/// # Safety
/// The port lock pins the unsettled request. Released has no request.
#[expect(clippy::expect_used, reason = "a Dir call has a typed operation")]
pub(super) unsafe fn dir_fields(call: &PortCall) -> [&[u8]; 2] {
    let empty: &[u8] = &[];
    // SAFETY: only operations with an input field access the caller.
    unsafe {
        match DirOp::from_word(call.words[0]).expect("Dir call has a typed operation") {
            DirOp::Open
            | DirOp::OpenDir
            | DirOp::Stat
            | DirOp::Mkdir
            | DirOp::Remove
            | DirOp::RemoveTree
            | DirOp::Entries => {
                let r = &*call.request;
                [request_bytes(r.path, r.path_len), empty]
            }
            DirOp::Rename | DirOp::RenameDir => {
                let r = &*call.request;
                let path = request_bytes(r.path, r.path_len);
                let (from, to) = path.split_at(call.words[2] as usize);
                [from, &to[1..]]
            }
            DirOp::Mkdtemp | DirOp::Write | DirOp::Mkstemp | DirOp::WriteAt => {
                let b = (*call.request).buffer;
                let input = request_bytes(b.data, b.len);
                if call.words[0] == DirOp::WriteAt.word() {
                    [empty, input]
                } else {
                    [input, empty]
                }
            }
            _ => [empty, empty],
        }
    }
}

/// A data field of an unsettled call: the bytes the caller's request holds.
/// # Safety
/// The call is unsettled, so its caller is parked inside `drive`.
pub(super) unsafe fn field_bytes(vocab: Vocab, call: &PortCall, field: u64) -> &[u8] {
    // SAFETY: forwarded.
    unsafe {
        if vocab == Vocab::Dir {
            return match field {
                1 | 2 => dir_fields(call)[(field - 1) as usize],
                _ => &[],
            };
        }
        let r = &*call.request;
        let buffer = request_bytes(r.buffer.data, r.buffer.len);
        if vocab == Vocab::Net
            && let Some(op) = UnixOperation::describe(r.operation)
        {
            let unix = &*r.path.cast::<UnixRequest>();
            return match usize::try_from(field).ok().and_then(|i| op.fields.get(i)) {
                Some(UnixField::Root(_)) => unix.root.as_bytes(),
                Some(UnixField::Path) => unix.path.as_bytes(),
                Some(UnixField::Bytes) => buffer,
                _ => &[],
            };
        }
        match (vocab, call.words[0], field) {
            (Vocab::Stream, 0, 0) => buffer,
            (Vocab::Net, NET_RESOLVE, 0) => hirsel_rt_host::tls::bytes(
                &(*r.path.cast::<hirsel_rt_host::resolve::ResolveRequest>()).raw_name,
            ),
            (Vocab::Net, udp::SEND, _) => hirsel_rt_host::udp_net::served::payload(r, field),
            (Vocab::Exec, exec::SPAWN, _) => {
                let call = &(*r.path.cast::<Call<SpawnCall>>()).data;
                match field {
                    0 => call.launch.program.as_bytes(),
                    1 => &call.served_payloads[0],
                    2 => &call.served_payloads[1],
                    3 => call.launch.dir.as_bytes(),
                    4 => call.launch.path.as_bytes(),
                    _ => &[],
                }
            }
            (Vocab::Exec, exec::SEND, 1) | (Vocab::Net, NET_SEND | NET_SEND_SECRET, 1) => buffer,
            (Vocab::Exec, exec::SEND, 2) | (Vocab::Net, NET_SEND | NET_SEND_SECRET, 2) => {
                let n = &*r.path.cast::<hirsel_rt_host::net::NetworkRequest>();
                request_bytes((*n.send_tail).data, (*n.send_tail).len)
            }
            // A handshake's canonical name and its offer as ALPN wire
            // bytes (NOTES 32).
            (Vocab::Net, NET_HANDSHAKE | NET_PRESENT, 1) => hirsel_rt_host::tls::view_bytes(
                &(*r.path.cast::<hirsel_rt_host::tls::TlsRequest>()).name,
            ),
            (Vocab::Net, NET_HANDSHAKE | NET_PRESENT, 2) => hirsel_rt_host::tls::view_bytes(
                &(*r.path.cast::<hirsel_rt_host::tls::TlsRequest>()).alpn,
            ),
            // A presenting client's chain run; its key stays with the run
            // (TLS-1).
            (Vocab::Net, NET_PRESENT, 4) => hirsel_rt_host::tls::view_bytes(
                &(*r.path.cast::<hirsel_rt_host::tls::TlsRequest>()).chain,
            ),
            // A server handshake's chain run and its ALPN wire bytes; the
            // key stays with the run (TLS-9).
            (Vocab::Net, NET_SERVE | NET_VERIFY, 1) => hirsel_rt_host::tls::view_bytes(
                &(*r.path
                    .cast::<hirsel_rt_host::tls_server::TlsAcceptRequest>())
                .chain,
            ),
            (Vocab::Net, NET_SERVE | NET_VERIFY, 2) => hirsel_rt_host::tls::view_bytes(
                &(*r.path
                    .cast::<hirsel_rt_host::tls_server::TlsAcceptRequest>())
                .alpn,
            ),
            (Vocab::Net, NET_VERIFY, 3) => hirsel_rt_host::tls::view_bytes(
                &(*r.path
                    .cast::<hirsel_rt_host::tls_server::TlsAcceptRequest>())
                .roots,
            ),
            (Vocab::Net, NET_VERIFY, 4) => hirsel_rt_host::tls::view_bytes(
                &(*r.path
                    .cast::<hirsel_rt_host::tls_server::TlsAcceptRequest>())
                .expected,
            ),
            _ => &[],
        }
    }
}

impl Port {
    /// Encode the operation on a served Exec or one of its live handles.
    pub(super) fn exec_words(&self, request: &Request) -> Option<[u64; 11]> {
        let mut words = [0; 11];
        let b = request.buffer;
        match request.operation {
            EXEC_SPAWN => {
                // SAFETY: the spawn adapter exclusively lends the typed call.
                let call =
                    unsafe { &mut (*request.path.cast_mut().cast::<Call<SpawnCall>>()).data };
                let launch = &call.launch;
                call.served_payloads = launch.served_payloads();
                words[..6].copy_from_slice(&[
                    exec::SPAWN,
                    launch.program.len() as u64,
                    call.served_payloads[0].len() as u64,
                    call.served_payloads[1].len() as u64,
                    launch.dir.len() as u64,
                    launch.path.len() as u64,
                ]);
                words[6..9].copy_from_slice(&launch.io.words());
            }
            EXEC_RESIZE => {
                let id = self.socket(request.handle, Kind::Proc)?;
                let [cols, rows] = unsafe { (*request.path.cast::<Call<ProcCall>>()).data.size };
                words[..4].copy_from_slice(&[exec::RESIZE, id, cols.into(), rows.into()]);
            }
            EXEC_WAIT | EXEC_SIGNAL => {
                let id = self.socket(request.handle, Kind::Proc)?;
                let op = if request.operation == EXEC_WAIT {
                    exec::AWAIT
                } else {
                    exec::SIGNAL
                };
                words[..3].copy_from_slice(&[op, id, u64::from(request.mode)]);
            }
            RECV_BOUNDED | SEND_PAIR => {
                // SAFETY: the pipe I/O adapter pins its request and any tail.
                let net = unsafe { &*request.path.cast::<hirsel_rt_host::net::NetworkRequest>() };
                if request.operation == RECV_BOUNDED {
                    let id = self.socket(request.handle, Kind::PipeRead)?;
                    let room = b.capacity.saturating_sub(b.len) as u64;
                    words[..4].copy_from_slice(&[exec::RECV, id, room, net.max_receive]);
                } else {
                    let id = self.socket(request.handle, Kind::PipeWrite)?;
                    let tail = unsafe { (*net.send_tail).len };
                    words[..4].copy_from_slice(&[exec::SEND, id, b.len as u64, tail as u64]);
                }
            }
            _ => return None,
        }
        Some(words)
    }
}
