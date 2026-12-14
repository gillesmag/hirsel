pub const SOURCE: &str = r#"
fn p3_udp_native(n: Net, c: Clock) -> u64 waits {
    // 1. tx_ack: true on UdpOptions refused with Other(22) before issue.
    let bad_tx_ack = UdpOptions(
        slots: 4,
        slot_bytes: 1536,
        recv_bytes: 0,
        send_bytes: 0,
        busy_poll_us: 0,
        stamps: Some(Stamps(
            clock: c,
            domain: Software,
            mask: TimestampMask(rx: false, tx_sched: false, tx_sw: false, tx_hw: false, tx_ack: true),
        )),
    )
    let tx_ack_refused = match host.udp_open(n, false, bad_tx_ack) {
        Error(Other(22)) => true,
        _ => false,
    }
    if !tx_ack_refused { return 1 }

    // 2. Default host.net.busy_poll_us = 0 refuses busy_poll_us > 0 with Exhausted.
    let busy_opts = UdpOptions(
        slots: 4,
        slot_bytes: 1536,
        recv_bytes: 0,
        send_bytes: 0,
        busy_poll_us: 10,
        stamps: None,
    )
    let busy_refused = match host.udp_open(n, false, busy_opts) {
        Error(Exhausted) => true,
        _ => false,
    }
    if !busy_refused { return 2 }

    // 3. Default host.net.hw_timestamps = false refuses Hardware with Exhausted.
    let hw_opts = UdpOptions(
        slots: 4,
        slot_bytes: 1536,
        recv_bytes: 0,
        send_bytes: 0,
        busy_poll_us: 0,
        stamps: Some(Stamps(
            clock: c,
            domain: Hardware,
            mask: TimestampMask(rx: true, tx_sched: false, tx_sw: false, tx_hw: false, tx_ack: false),
        )),
    )
    let hw_refused = match host.udp_bind(n, Addr(ip: V4(127, 0, 0, 1), port: 0), hw_opts) {
        Error(Exhausted) => true,
        _ => false,
    }
    if !hw_refused { return 3 }

    // 4. SocketCeiling refuses SW timestamps with Denied before issue.
    let sw_opts = UdpOptions(
        slots: 4,
        slot_bytes: 1536,
        recv_bytes: 0,
        send_bytes: 0,
        busy_poll_us: 0,
        stamps: Some(Stamps(
            clock: c,
            domain: Software,
            mask: TimestampMask(rx: true, tx_sched: false, tx_sw: false, tx_hw: false, tx_ack: false),
        )),
    )
    let mut strict_rules: List[Rule] = list.new()
    list.push(
        mut strict_rules,
        Rule(dir: UdpBind, prefix: V4(127, 0, 0, 1), bits: 32, ports: (0, 65535), reach: Any),
    )
    list.push(
        mut strict_rules,
        SocketCeiling(
            max_recv_bytes: 0,
            max_send_bytes: 0,
            max_busy_poll_us: 0,
            allow_tcp_tuning: false,
            allow_sw_stamps: false,
            allow_hw_stamps: false,
            allowed_dscp: 1,
        ),
    )
    let strict = result.unwrap(net.narrow(n, strict_rules))
    let ceiling_denied = match host.udp_bind(strict, Addr(ip: V4(127, 0, 0, 1), port: 0), sw_opts) {
        Error(Denied) => true,
        _ => false,
    }
    if !ceiling_denied { return 4 }

    // 5. Loopback UDP with Software RX stamps receives Some(RxStamp(Software, Exact, ns > 0)).
    let (take recv0, addr_sw) = result.unwrap(
        host.udp_bind(n, Addr(ip: V4(127, 0, 0, 1), port: 0), sw_opts),
    )
    let mut receiver = take recv0
    let mut sender = result.unwrap(host.udp_open(n, false, net.udp_defaults()))
    let payload = b"udp-stamped"
    let mut tx: List[UdpTx] = list.with_capacity(1)
    list.push(mut tx, UdpTx(to: addr_sw, at: 0, len: list.len(payload), ecn: 0, dscp: 0))
    let until = At(c, host.mono_ns(c) + 5000000000u64)
    if result.unwrap(host.udp_send(mut sender, payload, tx, until)) != 1u64 { return 5 }

    let mut rx_buf: Bytes = list.with_capacity(64)
    let mut rx_pkts: List[UdpPacket] = list.with_capacity(2)
    if result.unwrap(host.udp_recv(mut receiver, mut rx_buf, mut rx_pkts, until)) != 1u64 {
        return 6
    }
    if rx_buf != payload { return 7 }
    let UdpPacket(peer: _, at, len, truncated, ecn: _, stamp) = rx_pkts[0]
    if at != 0u64 || len != 11u64 || truncated { return 8 }
    let stamp_ok = match stamp {
        Some(s) => {
            let dom_ok = match s.domain {
                Software => true,
                Hardware => false,
            }
            let qual_ok = match s.quality {
                Exact => true,
                _ => false,
            }
            dom_ok && qual_ok && s.ns > 0u64
        },
        None => false,
    }
    if !stamp_ok { return 9 }

    // 6. Unstamped loopback UDP (net.udp_defaults()) delivers UdpPacket.stamp == None.
    let (take plain0, addr_plain) = result.unwrap(
        host.udp_bind(n, Addr(ip: V4(127, 0, 0, 1), port: 0), net.udp_defaults()),
    )
    let mut plain_rx = take plain0
    list.clear(mut tx)
    list.push(mut tx, UdpTx(to: addr_plain, at: 0, len: list.len(payload), ecn: 0, dscp: 0))
    if result.unwrap(host.udp_send(mut sender, payload, tx, until)) != 1u64 { return 10 }
    list.clear(mut rx_buf)
    list.clear(mut rx_pkts)
    if result.unwrap(host.udp_recv(mut plain_rx, mut rx_buf, mut rx_pkts, until)) != 1u64 {
        return 11
    }
    let UdpPacket(stamp: plain_stamp, ..) = rx_pkts[0]
    let none_ok = match plain_stamp {
        None => true,
        Some(_) => false,
    }
    if !none_ok { return 12 }

    let _ = take plain_rx
    let _ = take receiver
    let _ = take sender
    88
}
"#;
