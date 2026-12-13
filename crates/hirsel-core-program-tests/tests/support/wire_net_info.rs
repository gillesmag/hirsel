pub const SOURCE: &str = r#"
fn is_established(s: TcpState) -> bool noalloc {
    match s {
        Established => true,
        _ => false,
    }
}

fn unwrap_u64(v: Option[u64]) -> u64 noalloc {
    match v {
        Some(n) => n,
        None => 0,
    }
}

fn wire_info(n: Net, _c: Clock) -> u64 waits {
    let (listener0, local_address) = result.unwrap(
        host.listen(n, Addr(ip: V4(127u8, 0u8, 0u8, 1u8), port: 0u16), 16u16),
    )
    let mut listener = take listener0
    let client = result.unwrap(host.connect(n, local_address, Never))
    let (server, _peer) = result.unwrap(host.accept(mut listener, Never))

    // 1. Whole socket: net.info
    let before = result.unwrap(net.info(client))
    if !is_established(before.state) || before.snd_mss == 0 || before.snd_cwnd_bytes < before.snd_mss {
        let _ = take client
        let _ = take server
        let _ = take listener
        return 1
    }

    // 2. Split halves: net.read_info and net.write_info
    let (cr0, cw0) = net.split(take client)
    let (sr0, sw0) = net.split(take server)
    let mut cr = take cr0
    let mut cw = take cw0
    let mut sr = take sr0
    let mut sw = take sw0

    let ri = result.unwrap(net.read_info(cr))
    let wi = result.unwrap(net.write_info(cw))
    if !is_established(ri.state) || !is_established(wi.state) || wi.snd_cwnd_bytes < wi.snd_mss {
        let _ = take cr
        let _ = take cw
        let _ = take sr
        let _ = take sw
        let _ = take listener
        return 2
    }

    // 3. Exchange bytes and check monotonic byte progress.
    let payload = string.as_bytes("0123456789abcdef0123456789abcdef")
    let sent1 = result.unwrap(host.send_pair(mut cw, payload, payload, Never))
    let mut recv1: Bytes = list.with_capacity(64)
    while list.len(recv1) < sent1 {
        let _ = result.unwrap(host.recv_bounded(mut sr, mut recv1, sent1 - list.len(recv1), Never))
    }
    let sent2 = result.unwrap(host.send_pair(mut sw, payload, payload, Never))
    let mut recv2: Bytes = list.with_capacity(64)
    while list.len(recv2) < sent2 {
        let _ = result.unwrap(host.recv_bounded(mut cr, mut recv2, sent2 - list.len(recv2), Never))
    }

    let after = result.unwrap(net.write_info(cw))
    let bs_before = unwrap_u64(before.bytes_sent)
    let bs_after = unwrap_u64(after.bytes_sent)
    let br_before = unwrap_u64(before.bytes_received)
    let br_after = unwrap_u64(after.bytes_received)
    if bs_after < bs_before + sent1 || br_after < br_before + sent2 {
        let _ = take cr
        let _ = take cw
        let _ = take sr
        let _ = take sw
        let _ = take listener
        return 3
    }

    // 4. SharedReceive: read member (10), lent writer (20), and absent key -> Other(ENOENT).
    let (tx, rx): (Sender[u64], Receiver[u64]) = channel.new(4)
    let mut shared = result.unwrap(host.shared_receive(take tx, 7u64))
    let _ = result.unwrap(host.shared_add(mut shared, take cr, 10u64))
    let _ = result.unwrap(host.shared_add_writer(mut shared, take cw, 20u64))

    let s_read = result.unwrap(host.shared_info(shared, 10u64))
    let s_write = result.unwrap(host.shared_info(shared, 20u64))
    let missing_ok = match host.shared_info(shared, 999u64) {
        Error(Other(code)) => code != 0,
        _ => false,
    }

    let _ = take shared
    let _ = take rx
    let _ = take sr
    let _ = take sw
    let _ = take listener

    if is_established(s_read.state) && is_established(s_write.state) && s_read.snd_cwnd_bytes >= s_read.snd_mss && missing_ok {
        42
    } else {
        4
    }
}
"#;
