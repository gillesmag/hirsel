//! Path and packet rows for Unix sockets. Endpoints are logical root/path pairs.
use super::{Args, Fault, Out, Request, ResourceKind, Status, ordinal_of, put_varint};
use hirsel_core_ids::host_op::*;
use hirsel_rt_host::unix_net::{UnixField, UnixHandle, UnixOperation, UnixReply, UnixRequest};

pub(super) fn kind(reply: UnixReply) -> Option<ResourceKind> {
    match reply {
        UnixReply::Created(UnixHandle::Stream) => Some(ResourceKind::UnixStream),
        UnixReply::Created(UnixHandle::Listener) => Some(ResourceKind::UnixListener),
        UnixReply::Created(UnixHandle::Datagram) => Some(ResourceKind::Datagram),
        UnixReply::Done | UnixReply::Packet => None,
    }
}

pub(super) fn can_park(operation: u8) -> bool {
    matches!(
        operation,
        UNIX_CONNECT | UNIX_ACCEPT | DATAGRAM_SEND | DATAGRAM_SEND_TO | DATAGRAM_RECV
    )
}

pub(super) unsafe fn canonical(r: &Request, op: UnixOperation) -> Args {
    // SAFETY: each Unix operation pins this extension and its buffer.
    unsafe {
        let req = &*r.path.cast::<UnixRequest>();
        let mut args = Vec::new();
        for field in op.fields {
            let part = match field {
                UnixField::Root(_) => Some(req.root.as_bytes()),
                UnixField::Path => Some(req.path.as_bytes()),
                UnixField::Backlog => {
                    args.extend_from_slice(&req.backlog.to_le_bytes());
                    None
                }
                _ => None,
            };
            if let Some(part) = part {
                put_varint(&mut args, part.len() as u64);
                args.extend_from_slice(part);
            }
        }
        if can_park(r.operation) {
            if let Some((_, clock, at)) = req.until {
                put_varint(&mut args, ordinal_of(clock) as u64);
                args.extend_from_slice(&at.to_le_bytes());
            } else {
                args.push(0);
            }
        }
        match op.fields.last() {
            Some(UnixField::Bytes) => {
                let bytes = super::buffer_bytes(&r.buffer);
                put_varint(&mut args, bytes.len() as u64);
                return Args::of_parts(&[&args, bytes]);
            }
            _ => {}
        }
        Args::of(&args)
    }
}

pub(super) fn delivery(
    r: &Request,
    reply: UnixReply,
    out: &Out,
    objects: u64,
    recorded_spare: Option<u64>,
) -> Result<(), Fault> {
    let op = r.operation;
    if out.status == Status::Ok {
        if reply == UnixReply::Packet {
            let space = recorded_spare.ok_or(Fault::Corrupt)?;
            let count = space.min(out.value);
            let Some((&flag, payload)) = out.payload.split_first() else {
                return Err(Fault::Corrupt);
            };
            if out.value > isize::MAX as u64
                || flag != u8::from(out.value > space)
                || out.written != Some(count)
                || payload.len() as u64 != count
            {
                return Err(Fault::Corrupt);
            }
        } else {
            let expected = if matches!(reply, UnixReply::Created(_)) {
                objects + 1
            } else {
                0
            };
            if out.value != expected || !out.payload.is_empty() {
                return Err(Fault::Corrupt);
            }
        }
    } else {
        if out.value != 0 || out.written.unwrap_or(0) != 0 || !out.payload.is_empty() {
            return Err(Fault::Corrupt);
        }
        match out.status {
            Status::Aborted | Status::TimedOut if can_park(op) => {}
            Status::Error {
                tag: 1..=3,
                code: 0,
            }
            | Status::Error {
                tag: 8,
                code: 1..=4095,
            } => {}
            Status::Error { tag: 4, code: 0 } if matches!(op, UNIX_LISTEN | DATAGRAM_BIND) => {}
            Status::Error {
                tag: 10,
                code: 1..=4095,
            } if op == UNIX_LISTEN => {}
            Status::Error { tag: 13, code: 0 } if delivers_exhausted(NetCall::Host(op)) => {}
            _ => return Err(Fault::Corrupt),
        }
    }
    Ok(())
}
