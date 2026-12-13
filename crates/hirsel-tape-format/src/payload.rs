use super::Corrupt;

pub fn carries_payload(op: u8) -> bool {
    use crate::op::*;
    matches!(
        op,
        READ | READ_AT
            | MKDTEMP
            | MKSTEMP
            | RANDOM
            | LISTEN
            | ACCEPT
            | LOCAL_ADDR
            | PEER_ADDR
            | RECV_BOUNDED
            | TLS_CONNECT
            | TLS_CONNECT_PROFILED
            | TLS_HELLO
            | TLS_ACCEPT
            | TLS_ACCEPT_PROFILED
            | SECRET_MAC
            | MEDIA_SIGN_KEY
            | MEDIA_KEY_SHARE
            | MEDIA_CAPTURE
            | CRED_FETCH
            | RESOLVE
            | STDIN_READ
            | NEXT_ENTRIES
            | STAT
            | STAT_FILE
            | EXEC_SPAWN
            | DATAGRAM_RECV
            | UDP_OPEN
            | UDP_BIND
            | UDP_BIND_GROUP
            | UDP_RECV
            | UDP_TRY_RECV
            | UDP_LOCAL_ADDR
            | PORT_NEXT
            | PLACES_CALL
            | SEED_READ
            | HUB_CALL
            | CHILD_CALL
            | PLACE_LINK_OPEN
            | PLACE_LINK_SEND
            | PLACE_LINK_RECV
    )
}

pub(super) fn slot_op(op: u8) -> bool {
    use crate::op::*;
    matches!(
        op,
        PLACES_CALL
            | SEED_READ
            | HUB_CALL
            | CHILD_CALL
            | PLACE_LINK_OPEN
            | PLACE_LINK_SEND
            | PLACE_LINK_RECV
    )
}

pub(super) fn slot_payload(op: u8, ok: bool, payload: &[u8]) -> Result<(), Corrupt> {
    use crate::op::*;
    use hirsel_core_ids::launch::exchange::valid_reply;
    let valid = match (ok, payload) {
        (false, rest) => rest.is_empty(),
        (true, _) if op == SEED_READ => true,
        (true, []) => false,
        (true, [status, rest @ ..]) => {
            (*status == 0 || rest.is_empty())
                && match op {
                    PLACES_CALL | HUB_CALL | CHILD_CALL => valid_reply(payload),
                    PLACE_LINK_OPEN => *status != 0 || !rest.is_empty(),
                    PLACE_LINK_SEND => rest.is_empty(),
                    _ => true,
                }
        }
    };
    valid.then_some(()).ok_or(Corrupt)
}

pub fn tls_connect_payload(bytes: &[u8]) -> Result<(&[u8], &[u8; 32], &[u8]), Corrupt> {
    let (&alpn_len, rest) = bytes.split_first().ok_or(Corrupt)?;
    let (alpn, rest) = rest
        .split_at_checked(usize::from(alpn_len))
        .ok_or(Corrupt)?;
    let (peer, rest) = rest.split_first_chunk::<32>().ok_or(Corrupt)?;
    let (&binding_len, binding) = rest.split_first().ok_or(Corrupt)?;
    if !matches!(binding_len, 0 | 32 | 48 | 64) || usize::from(binding_len) != binding.len() {
        return Err(Corrupt);
    }
    Ok((alpn, peer, binding))
}

pub fn tls_hello_payload(bytes: &[u8]) -> Result<(&[u8], &[u8]), Corrupt> {
    let valid = |&b: &u8| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.');
    let (&len, rest) = bytes.split_first().ok_or(Corrupt)?;
    let (name, offers) = rest.split_at_checked(usize::from(len)).ok_or(Corrupt)?;
    if name.len() > 253 || !name.iter().all(valid) || offers.len() > usize::from(u16::MAX) {
        return Err(Corrupt);
    }
    let mut wire = offers;
    while let Some((&len, rest)) = wire.split_first() {
        wire = rest
            .get(usize::from(len)..)
            .filter(|_| len > 0)
            .ok_or(Corrupt)?;
    }
    Ok((name, offers))
}

pub type VerifiedClient<'a> = (&'a [u8], &'a [u8; 32]);

pub fn tls_accept_payload(
    bytes: &[u8],
) -> Result<(Option<u8>, Option<VerifiedClient<'_>>), Corrupt> {
    let (&chosen, rest) = bytes.split_first().ok_or(Corrupt)?;
    let chosen = match chosen {
        0 => None,
        n @ 1..=16 => Some(n - 1),
        _ => return Err(Corrupt),
    };
    let Some((&len, rest)) = rest.split_first() else {
        return Ok((chosen, None));
    };
    let valid = |&b: &u8| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b':');
    let (name, peer) = rest.split_at_checked(usize::from(len)).ok_or(Corrupt)?;
    let peer = <&[u8; 32]>::try_from(peer).map_err(|_| Corrupt)?;
    if name.is_empty() || name.len() > 253 || !name.iter().all(valid) {
        return Err(Corrupt);
    }
    Ok((chosen, Some((name, peer))))
}

pub(super) fn address(bytes: &[u8]) -> Result<(), Corrupt> {
    let [family, rest @ ..] = bytes else {
        return Err(Corrupt);
    };
    if bytes.len() != 19
        || *family > 1
        || (*family == 0 && rest[..8].iter().chain(&rest[12..16]).any(|&n| n != 0))
    {
        return Err(Corrupt);
    }
    Ok(())
}
