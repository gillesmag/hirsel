use crate::cases::inputs_with_core;
use hirsel_core_eval as eval;
use hirsel_core_front::*;
use hirsel_core_resolve::NameIndex;

fn canonical(source: &str) -> (NameIndex, Vec<ModuleInput>) {
    inputs_with_core(source, &crate::repo().join("core/core"))
}

#[test]
fn p3_tcp_options_stamps_lowering_and_wf() {
    let source = r#"
fn exercise_all(n: Net, c: Clock, take tx: Sender[u64]) -> bool waits {
    let mask = TimestampMask(rx: true, tx_sched: true, tx_sw: true, tx_hw: false, tx_ack: true)
    let opts = TcpOptions(
        nodelay: false,
        quick_ack: true,
        keepalive: Some(TcpKeepalive(idle_s: 30, interval_s: 5, count: 3)),
        user_timeout_ms: 5000,
        notsent_lowat: 16384,
        recv_bytes: 65536,
        send_bytes: 65536,
        busy_poll_us: 0,
        stamps: Some(Stamps(clock: c, domain: Software, mask: mask)),
    )
    let addr = Addr(ip: V4(127u8, 0u8, 0u8, 1u8), port: 8080u16)
    let _ = host.listen_with(n, addr, 16u16, net.tcp_defaults())
    let Ok(sock) = host.connect_with(n, addr, opts, Never) else {
        let _ = take tx
        return false
    }
    let mut sock = take sock
    let _ = host.tcp_set_option(mut sock, Nodelay(true))
    let _ = host.tcp_set_option(mut sock, Keepalive(None))
    let _ = host.tcp_set_option(mut sock, UserTimeoutMs(1000))
    let _ = host.tcp_set_option(mut sock, NotsentLowat(8192))
    let _ = net.tcp_options(sock)
    let _ = net.info(sock)
    let (r, w) = net.split(take sock)
    let mut r = take r
    let mut w = take w
    let _ = host.tcp_quick_ack(mut r)
    let _ = net.read_info(r)
    let _ = net.write_info(w)
    let mut buf: Bytes = list.with_capacity(16)
    let _ = host.recv_stamped(mut r, mut buf, 16u64, Never)
    let Ok(sr) = host.shared_receive(take tx, 4u64) else {
        let _ = take r
        let _ = take w
        return false
    }
    let mut sr = take sr
    let _ = host.shared_take_stamped(mut sr, mut buf)
    let _ = host.shared_send_stamped(mut sr, 1u64, buf, buf)
    let _ = host.shared_tx_stamp(mut sr)
    let _ = host.shared_tx_stamps_dropped(sr)
    let _ = host.shared_info(sr, 1u64)
    let _ = take r
    let _ = take w
    let _ = take sr
    true
}
"#;
    let (index, modules) = canonical(source);
    let p = Program::declare(&index, &modules);
    assert!(p.refusals.is_empty(), "{:?}", p.refusals);
    let (module, _) =
        crate::SourceProgram::from_inputs(&index, &modules, |d| d.package_is("app", "1"));
    hirsel_core_ir::wf::module(&module).unwrap();
}

#[test]
fn p3_socket_ceiling_and_provide_net_op_roundtrip_eval() {
    let source = r#"
fn server(take port: Served[NetOp]) -> bool waits {
    let mut server = take port
    let mut handled: u64 = 0
    while handled < 8 {
        let Some(call) = provide.next(mut server) else {
            return false
        }
        let mut call = take call
        match provide.net_op(call) {
            Released(id: _, part: _) => {
                let _ = provide.reply(mut server, take call, provide.net_reply(Done))
            },
            ConnectWith(addr, public: _, opts) => {
                let is_default = opts.nodelay && opts.notsent_lowat == 0 && opts.user_timeout_ms == 0
                let is_tuned = !opts.nodelay && opts.notsent_lowat == 16384 && opts.user_timeout_ms == 5000
                let reply: NetReply = if is_default {
                    Socket(3u64, addr)
                } else if is_tuned {
                    Socket(1u64, addr)
                } else {
                    Failed(Refused)
                }
                let _ = provide.reply(mut server, take call, provide.net_reply(reply))
                handled = handled + 1
            },
            Connect(addr, public: _) => {
                let _ = provide.reply(mut server, take call, provide.net_reply(Socket(2u64, addr)))
                handled = handled + 1
            },
            TcpSetOption(socket: _, update) => {
                let ok = match update {
                    Nodelay(v) => v,
                    _ => false,
                }
                let reply: NetReply = if ok { Done } else { Failed(Refused) }
                let _ = provide.reply(mut server, take call, provide.net_reply(reply))
                handled = handled + 1
            },
            TcpQuickAck(socket: _) => {
                let _ = provide.reply(mut server, take call, provide.net_reply(Done))
                handled = handled + 1
            },
            TcpOptions(socket: _, room: _) => {
                let mut eff_buf: Bytes = list.with_capacity(48)
                let mut j: u64 = 0
                while j < 48 {
                    let b: u8 = if j == 0 {
                        3u8
                    } else if j == 29 {
                        0x40u8
                    } else {
                        0u8
                    }
                    list.push(mut eff_buf, b)
                    j = j + 1
                }
                assert(provide.fill(mut server, mut call, eff_buf) == 48)
                let _ = provide.reply(mut server, take call, provide.net_reply(EffectiveOptions))
                handled = handled + 1
            },
            TcpInfo(socket: _, room: _) => {
                let mut info_buf: Bytes = list.with_capacity(96)
                let mut j: u64 = 0
                while j < 96 {
                    let b: u8 = if j == 8 {
                        250u8
                    } else if j == 20 {
                        0xa8u8
                    } else if j == 21 {
                        0x05u8
                    } else {
                        0u8
                    }
                    list.push(mut info_buf, b)
                    j = j + 1
                }
                assert(provide.fill(mut server, mut call, info_buf) == 96)
                let _ = provide.reply(mut server, take call, provide.net_reply(TransportInfo))
                handled = handled + 1
            },
            RecvStamped(socket: _, room: _, max: _) => {
                assert(provide.fill(mut server, mut call, b"hi") == 2)
                let stamp = RxStamp(domain: Software, quality: Coalesced, ns: 987654321u64)
                let _ = provide.reply(
                    mut server,
                    take call,
                    provide.net_reply(StampedCount(count: 2u64, stamp: Some(stamp))),
                )
                handled = handled + 1
            },
            _ => {
                let _ = provide.reply(mut server, take call, provide.net_reply(Failed(Refused)))
                return false
            },
        }
    }
    true
}

fn roundtrip(tasks: Tasks) -> bool waits {
    let (root, port) = provide.net(bytes 1024)
    let srv = task.spawn(tasks, bytes 65536, take port, server)
    let addr = Addr(ip: V4(127u8, 0u8, 0u8, 1u8), port: 9000u16)

    // CAP-7 monotone SocketCeiling: strict ceiling refuses non-default TCP & nonzero UDP buffers
    let mut strict_rules: List[Rule] = list.new()
    list.push(
        mut strict_rules,
        Rule(dir: Connect, prefix: V4(127u8, 0u8, 0u8, 1u8), bits: 32u8, ports: (1u16, 65535u16), reach: Any),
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
    let strict = result.unwrap(net.narrow(root, strict_rules))

    // Re-narrowing without SocketCeiling must retain parent ceiling (CAP-7)
    let mut child_rules: List[Rule] = list.new()
    list.push(
        mut child_rules,
        Rule(dir: Connect, prefix: V4(127u8, 0u8, 0u8, 1u8), bits: 32u8, ports: (1u16, 65535u16), reach: Any),
    )
    let strict_child = result.unwrap(net.narrow(strict, child_rules))

    let tuned = TcpOptions(
        nodelay: false,
        quick_ack: false,
        keepalive: None,
        user_timeout_ms: 5000,
        notsent_lowat: 16384,
        recv_bytes: 0,
        send_bytes: 0,
        busy_poll_us: 0,
        stamps: None,
    )
    let denied_tcp = match host.connect_with(strict_child, addr, tuned, Never) {
        Error(Denied) => true,
        _ => false,
    }
    if !denied_tcp { return false }
    let denied_udp = match host.udp_open(
        strict_child,
        false,
        UdpOptions(
            slots: 1,
            slot_bytes: 1536,
            recv_bytes: 4096,
            send_bytes: 0,
            busy_poll_us: 0,
            stamps: None,
        ),
    ) {
        Error(Denied) => true,
        _ => false,
    }
    if !denied_udp { return false }

    // Default options succeed even under strict ceiling (both connect and connect_with).
    let Ok(plain_sock) = host.connect(strict_child, addr, Never) else {
        return false
    }
    let _ = take plain_sock
    let Ok(def_sock) = host.connect_with(strict_child, addr, net.tcp_defaults(), Never) else {
        return false
    }
    let _ = take def_sock

    // Unrestricted root succeeds with tuned options and round-trips all NetOp/NetReply ops
    let Ok(sock) = host.connect_with(root, addr, tuned, Never) else {
        return false
    }
    let mut sock = take sock
    let Ok(()) = host.tcp_set_option(mut sock, Nodelay(true)) else { return false }
    let Ok(eff) = net.tcp_options(sock) else { return false }
    if !eff.nodelay || !eff.quick_ack_supported || eff.notsent_lowat != 16384 {
        return false
    }
    let Ok(info) = net.info(sock) else { return false }
    if info.rtt_us != 250 || info.snd_mss != 1448 {
        return false
    }
    let (r, w) = net.split(take sock)
    let mut r = take r
    let Ok(()) = host.tcp_quick_ack(mut r) else { return false }
    let mut buf: Bytes = list.with_capacity(16)
    let Ok((n, stamp)) = host.recv_stamped(mut r, mut buf, 16u64, Never) else { return false }
    let _ = take r
    let _ = take w
    if !result.unwrap(task.join(take srv)) { return false }
    if n != 2u64 || buf != b"hi" { return false }
    match stamp {
        Some(s) => s.domain == Software && s.quality == Coalesced && s.ns == 987654321u64,
        None => false,
    }
}
"#;
    let (module, functions) = crate::SourceProgram::lower(source, None);
    let run = eval::run(&module, functions["roundtrip"], &[1], 1 << 20);
    assert_eq!(run.outcome, eval::Outcome::Returned(vec![1]));
}

#[test]
fn p3_s5_udp_options_stamps_and_ceiling_roundtrip_eval() {
    let source = r#"
fn server(take port: Served[NetOp]) -> bool waits {
    let mut server = take port
    let mut handled: u64 = 0
    while handled < 3 {
        let Some(call) = provide.next(mut server) else {
            return false
        }
        let mut call = take call
        match provide.net_op(call) {
            Released(id: _, part: _) => {
                let _ = provide.reply(mut server, take call, provide.net_reply(Done))
            },
            UdpBind(
                addr,
                slots: 4,
                slot_bytes: 1536,
                recv_bytes: 0,
                send_bytes: 0,
                busy_poll_us: 25,
                stamps: Some(TimestampConfig(domain: Software, mask: TimestampMask(rx: true, ..))),
                members: 1,
                steer: Hash,
            ) => {
                let _ = provide.reply(
                    mut server,
                    take call,
                    provide.net_reply(UdpSockets(first: 11u64, count: 1u16, addr)),
                )
                handled = handled + 1
            },
            UdpOpen(
                v6: false,
                slots: 64,
                slot_bytes: 1536,
                recv_bytes: 0,
                send_bytes: 0,
                busy_poll_us: 0,
                stamps: None,
            ) => {
                let _ = provide.reply(
                    mut server,
                    take call,
                    provide.net_reply(UdpSockets(
                        first: 12u64,
                        count: 1u16,
                        addr: Addr(ip: V4(0u8, 0u8, 0u8, 0u8), port: 0u16),
                    )),
                )
                handled = handled + 1
            },
            UdpRecv(socket: 11, room: _, entries: _) => {
                assert(provide.fill(mut server, mut call, b"hi") == 2)
                let mut staged: List[UdpStaged] = list.with_capacity(1)
                let stamp = RxStamp(domain: Software, quality: Exact, ns: 123456789u64)
                list.push(
                    mut staged,
                    UdpStaged(
                        peer: Addr(ip: V4(127u8, 0u8, 0u8, 1u8), port: 4000u16),
                        len: 2,
                        appended: 2,
                        ecn: 1,
                        stamp: Some(stamp),
                    ),
                )
                assert(provide.fill_packets(mut server, mut call, take staged) == 1)
                let _ = provide.reply(mut server, take call, provide.net_reply(UdpPackets(count: 1)))
                handled = handled + 1
            },
            _ => {
                let _ = provide.reply(mut server, take call, provide.net_reply(Failed(Refused)))
                return false
            },
        }
    }
    true
}

fn roundtrip(tasks: Tasks) -> bool waits {
    let (root, port) = provide.net(bytes 4096)
    let (clock, _hand) = provide.clock(0, 0)
    let srv = task.spawn(tasks, bytes 65536, take port, server)
    let addr = Addr(ip: V4(127u8, 0u8, 0u8, 1u8), port: 5000u16)

    // 1. tx_ack: true on UdpOptions refused with Other(22) before issue.
    let bad_tx_ack = UdpOptions(
        slots: 4,
        slot_bytes: 1536,
        recv_bytes: 0,
        send_bytes: 0,
        busy_poll_us: 0,
        stamps: Some(Stamps(
            clock: clock,
            domain: Software,
            mask: TimestampMask(rx: false, tx_sched: false, tx_sw: false, tx_hw: false, tx_ack: true),
        )),
    )
    let tx_ack_refused = match host.udp_open(root, false, bad_tx_ack) {
        Error(Other(22)) => true,
        _ => false,
    }
    if !tx_ack_refused { return false }

    // 2. SocketCeiling enforces max_busy_poll_us, allow_sw_stamps, allow_hw_stamps for UDP.
    let mut rules: List[Rule] = list.new()
    list.push(
        mut rules,
        Rule(dir: UdpBind, prefix: V4(127u8, 0u8, 0u8, 1u8), bits: 32u8, ports: (1u16, 65535u16), reach: Any),
    )
    list.push(
        mut rules,
        SocketCeiling(
            max_recv_bytes: 0,
            max_send_bytes: 0,
            max_busy_poll_us: 10,
            allow_tcp_tuning: false,
            allow_sw_stamps: false,
            allow_hw_stamps: false,
            allowed_dscp: 1,
        ),
    )
    let strict = result.unwrap(net.narrow(root, rules))
    let sw_opts = UdpOptions(
        slots: 4,
        slot_bytes: 1536,
        recv_bytes: 0,
        send_bytes: 0,
        busy_poll_us: 0,
        stamps: Some(Stamps(
            clock: clock,
            domain: Software,
            mask: TimestampMask(rx: true, tx_sched: false, tx_sw: false, tx_hw: false, tx_ack: false),
        )),
    )
    let denied_sw = match host.udp_bind(strict, addr, sw_opts) {
        Error(Denied) => true,
        _ => false,
    }
    if !denied_sw { return false }
    let busy_opts = UdpOptions(
        slots: 4,
        slot_bytes: 1536,
        recv_bytes: 0,
        send_bytes: 0,
        busy_poll_us: 25,
        stamps: None,
    )
    let denied_busy = match host.udp_bind(strict, addr, busy_opts) {
        Error(Denied) => true,
        _ => false,
    }
    if !denied_busy { return false }

    // 3. Unrestricted root: udp_bind with busy_poll_us + Stamps, udp_open with net.udp_defaults(),
    //    and udp_recv delivering UdpPacket.stamp == Some(RxStamp(Software, Exact, 123456789)).
    let full_opts = UdpOptions(
        slots: 4,
        slot_bytes: 1536,
        recv_bytes: 0,
        send_bytes: 0,
        busy_poll_us: 25,
        stamps: Some(Stamps(
            clock: clock,
            domain: Software,
            mask: TimestampMask(rx: true, tx_sched: false, tx_sw: false, tx_hw: false, tx_ack: false),
        )),
    )
    let Ok((take recv_sock, _)) = host.udp_bind(root, addr, full_opts) else { return false }
    let mut recv_sock = take recv_sock
    let Ok(take open_sock) = host.udp_open(root, false, net.udp_defaults()) else { return false }
    let _ = take open_sock
    let mut data: Bytes = list.with_capacity(16)
    let mut packets: List[UdpPacket] = list.with_capacity(1)
    let Ok(1) = host.udp_recv(mut recv_sock, mut data, mut packets, Never) else { return false }
    let _ = take recv_sock
    let _ = take _hand
    if !result.unwrap(task.join(take srv)) { return false }
    if data != b"hi" || list.len(packets) != 1 { return false }
    let UdpPacket(peer, at, len, truncated, ecn, stamp) = packets[0]
    if peer.port != 4000u16 || at != 0 || len != 2 || truncated || ecn != 1 {
        return false
    }
    match stamp {
        Some(s) => s.domain == Software && s.quality == Exact && s.ns == 123456789u64,
        None => false,
    }
}
"#;
    let (module, functions) = crate::SourceProgram::lower(source, None);
    let run = eval::run(&module, functions["roundtrip"], &[1], 1 << 20);
    assert_eq!(run.outcome, eval::Outcome::Returned(vec![1]));
}
