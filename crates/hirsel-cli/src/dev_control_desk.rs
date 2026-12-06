use super::{DESK_HEADER_BYTES, DESK_PREFIX, IO_WAIT, State, at_socket, socket_path};
use crate::launcher::session::{DeskBoundary, DeskTarget};
use std::{
    fs,
    io::{self, Read, Write},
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

fn encode_desk_boundary(boundary: DeskBoundary, out: &mut Vec<u8>) {
    let (tag, branch, value) = match boundary {
        DeskBoundary::Latest => (0u8, 0u32, 0u64),
        DeskBoundary::Version(b, v) => (1u8, b, v),
        DeskBoundary::At(b, ms) => (2u8, b, ms),
    };
    out.push(tag);
    out.extend_from_slice(&branch.to_be_bytes());
    out.extend_from_slice(&value.to_be_bytes());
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

/// Sends one `store.desk_frame` request to a live `hirsel dev` session's serving Place over
/// its UID-verified control socket and returns `(pin, reply_bytes)`.
pub(crate) fn desk_exchange(
    directory: &str,
    pin: u64,
    target: DeskTarget,
    frame: &[u8],
) -> Result<(u64, Vec<u8>), (String, i32)> {
    const UNAVAILABLE: i32 = 75;
    let project = fs::canonicalize(directory).map_err(|e| {
        (
            format!("refused: invalid dev directory {directory}: {e}"),
            1,
        )
    })?;
    let socket = socket_path(&project)
        .map_err(|e| (format!("temporarily unavailable: {e}"), UNAVAILABLE))?;
    let mut stream = match at_socket(&socket, |p| UnixStream::connect(p)) {
        Ok(stream) => stream,
        Err(e)
            if matches!(
                e.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
            ) =>
        {
            return Err((
                format!(
                    "temporarily unavailable: no live hirsel dev session for {}",
                    project.display()
                ),
                UNAVAILABLE,
            ));
        }
        Err(e) => return Err((format!("temporarily unavailable: {e}"), UNAVAILABLE)),
    };
    let peer = hirsel_host_tools::peer_uid(&stream)
        .map_err(|e| (format!("temporarily unavailable: {e}"), UNAVAILABLE))?;
    if peer != crate::operator::operator_uid() {
        return Err(("refused: dev socket has a different peer UID".into(), 1));
    }
    hirsel_host_tools::socket_option(stream.set_read_timeout(Some(IO_WAIT)))
        .map_err(|e| (format!("temporarily unavailable: {e}"), UNAVAILABLE))?;
    hirsel_host_tools::socket_option(stream.set_write_timeout(Some(IO_WAIT)))
        .map_err(|e| (format!("temporarily unavailable: {e}"), UNAVAILABLE))?;
    let mut payload = Vec::with_capacity(DESK_PREFIX.len() + 35 + frame.len());
    payload.extend_from_slice(DESK_PREFIX);
    payload.extend_from_slice(&pin.to_be_bytes());
    match target {
        DeskTarget::Latest => {
            payload.push(0u8);
            payload.extend_from_slice(&0u32.to_be_bytes());
            payload.extend_from_slice(&0u64.to_be_bytes());
        }
        DeskTarget::Version(b, v) => {
            payload.push(1u8);
            payload.extend_from_slice(&b.to_be_bytes());
            payload.extend_from_slice(&v.to_be_bytes());
        }
        DeskTarget::At(b, ms) => {
            payload.push(2u8);
            payload.extend_from_slice(&b.to_be_bytes());
            payload.extend_from_slice(&ms.to_be_bytes());
        }
        DeskTarget::Diff(from, to) => {
            payload.push(3u8);
            encode_desk_boundary(from, &mut payload);
            encode_desk_boundary(to, &mut payload);
        }
        DeskTarget::DiffLast => {
            payload.push(4u8);
            payload.extend_from_slice(&0u32.to_be_bytes());
            payload.extend_from_slice(&0u64.to_be_bytes());
        }
        DeskTarget::DiffBase => {
            payload.push(5u8);
            payload.extend_from_slice(&0u32.to_be_bytes());
            payload.extend_from_slice(&0u64.to_be_bytes());
        }
    }
    payload.extend_from_slice(frame);
    let mut response = Vec::new();
    let max_reply = (crate::operator::MAX_FRAME as u64) + 16;
    (|| -> io::Result<()> {
        stream.write_all(&payload)?;
        stream.shutdown(std::net::Shutdown::Write)?;
        stream.take(max_reply).read_to_end(&mut response)?;
        Ok(())
    })()
    .map_err(|e| (format!("temporarily unavailable: {e}"), UNAVAILABLE))?;
    match response.split_first() {
        Some((0, rest)) if rest.len() >= 8 => {
            let answered = u64::from_be_bytes(rest[..8].try_into().unwrap());
            Ok((answered, rest[8..].to_vec()))
        }
        Some((1, detail)) => Err((format!("refused: {}", String::from_utf8_lossy(detail)), 1)),
        _ => Err((
            "temporarily unavailable: dev session closed the desk connection".into(),
            UNAVAILABLE,
        )),
    }
}
