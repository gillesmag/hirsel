//! The data fields an unsettled call's request holds.
use super::*;

/// A data field of an unsettled call: the bytes the caller's request holds.
/// # Safety
/// The call is unsettled, so its caller is parked inside `drive`.
pub(super) unsafe fn field_bytes<'a>(vocab: Vocab, call: &PortCall, field: u64) -> &'a [u8] {
    // SAFETY: forwarded.
    unsafe {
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
        if vocab == Vocab::Dir {
            let path = request_bytes(r.path, r.path_len);
            return match (DirOp::from_word(call.words[0]), field) {
                (
                    Some(
                        DirOp::Open
                        | DirOp::OpenDir
                        | DirOp::Stat
                        | DirOp::Mkdir
                        | DirOp::Remove
                        | DirOp::RemoveTree
                        | DirOp::Entries,
                    ),
                    1,
                ) => path,
                (Some(DirOp::Mkdtemp | DirOp::Write | DirOp::Mkstemp), 1)
                | (Some(DirOp::WriteAt), 2) => buffer,
                (Some(DirOp::Rename), 1) => &path[..call.words[2] as usize],
                (Some(DirOp::Rename), 2) => &path[call.words[2] as usize + 1..],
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
            _ => &[],
        }
    }
}
