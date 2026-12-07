use super::{DESK_HEADER_BYTES, IO_WAIT, State};
use crate::launcher::session::{DeskBoundary, DeskTarget};
use std::{
    io::{self, Write},
    os::unix::net::UnixStream,
    sync::atomic::Ordering,
};

fn decode_desk_boundary(bytes: &[u8]) -> Option<DeskBoundary> {
    if bytes.len() < 13 {
        return None;
    }
    let branch = u32::from_be_bytes(bytes[1..5].try_into().unwrap());
    let value = u64::from_be_bytes(bytes[5..13].try_into().unwrap());
    match bytes[0] {
        0 => Some(DeskBoundary::Latest),
        1 => Some(DeskBoundary::Version(branch, value)),
        2 => Some(DeskBoundary::At(branch, value)),
        _ => None,
    }
}

pub(super) fn serve(mut peer: UnixStream, state: &State, body: &[u8]) -> io::Result<()> {
    if body.len() < DESK_HEADER_BYTES {
        peer.write_all(&[1u8])?;
        peer.write_all(b"Malformed: truncated dev desk request")?;
        return Ok(());
    }
    let pin = u64::from_be_bytes(body[0..8].try_into().unwrap());
    let (target, frame_offset) = match body[8] {
        0 => (DeskTarget::Latest, DESK_HEADER_BYTES),
        1 => {
            let branch = u32::from_be_bytes(body[9..13].try_into().unwrap());
            let value = u64::from_be_bytes(body[13..21].try_into().unwrap());
            (DeskTarget::Version(branch, value), DESK_HEADER_BYTES)
        }
        2 => {
            let branch = u32::from_be_bytes(body[9..13].try_into().unwrap());
            let value = u64::from_be_bytes(body[13..21].try_into().unwrap());
            (DeskTarget::At(branch, value), DESK_HEADER_BYTES)
        }
        3 => {
            if body.len() < 35 {
                peer.write_all(&[1u8])?;
                peer.write_all(b"Malformed: truncated dev desk diff request")?;
                return Ok(());
            }
            let (Some(from), Some(to)) = (
                decode_desk_boundary(&body[9..22]),
                decode_desk_boundary(&body[22..35]),
            ) else {
                peer.write_all(&[1u8])?;
                peer.write_all(b"Malformed: unknown dev desk diff boundary")?;
                return Ok(());
            };
            (DeskTarget::Diff(from, to), 35)
        }
        4 => (DeskTarget::DiffLast, DESK_HEADER_BYTES),
        5 => (DeskTarget::DiffBase, DESK_HEADER_BYTES),
        _ => {
            peer.write_all(&[1u8])?;
            peer.write_all(b"Malformed: unknown dev desk target")?;
            return Ok(());
        }
    };
    let endpoint = state.desk.lock().unwrap().clone();
    let Some(endpoint) = endpoint else {
        peer.write_all(&[1u8])?;
        peer.write_all(b"Conflict: no serving Place in dev session")?;
        return Ok(());
    };
    let ask = state.desk_ask.fetch_add(1, Ordering::Relaxed) + 1;
    let frame = body[frame_offset..].to_vec();
    match endpoint.exchange(ask, pin, target, frame, IO_WAIT) {
        Ok((answered, reply)) => {
            peer.write_all(&[0u8])?;
            peer.write_all(&answered.to_be_bytes())?;
            peer.write_all(&reply)?;
        }
        Err(detail) => {
            peer.write_all(&[1u8])?;
            peer.write_all(detail.as_bytes())?;
        }
    }
    Ok(())
}
