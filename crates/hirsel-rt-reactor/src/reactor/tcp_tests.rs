use super::*;
use crate::{TcpKernelAllowance, TcpSettings, TcpSocketState};
use hirsel_core_net::tcp_options::TcpOptions;
use std::os::unix::net::UnixStream;

#[test]
fn tcp_settings_and_busy_poll_us_parsing() {
    use super::plan::{NetworkSettings, SettingsRefusal};

    let default = NetworkSettings::read(b"host_v1.Network()").unwrap();
    assert_eq!(
        default.tcp,
        TcpSettings {
            kernel_bytes: 2_147_483_648
        }
    );
    assert_eq!(default.busy_poll_us, 0);

    let custom = NetworkSettings::read(
        b"host_v1.Network(net: Some(NetSettings(busy_poll_us: Some(50000))), tcp: Some(TcpSettings(kernel_bytes: Some(2097152))))",
    )
    .unwrap();
    assert_eq!(custom.tcp.kernel_bytes, 2_097_152);
    assert_eq!(custom.busy_poll_us, 50_000);

    let zero_tcp =
        NetworkSettings::read(b"host_v1.Network(tcp: Some(TcpSettings(kernel_bytes: Some(0))))")
            .unwrap();
    assert_eq!(zero_tcp.tcp.kernel_bytes, 0);

    let over = NetworkSettings::read(
        b"host_v1.Network(net: Some(NetSettings(busy_poll_us: Some(50001))))",
    );
    assert_eq!(
        over,
        Err(SettingsRefusal::Range {
            field: "host.net.busy_poll_us",
            value: 50_001,
            min: 0,
            max: 50_000,
        })
    );
}

#[test]
fn tcp_kernel_allowance_reserves_refuses_and_refunds_across_socket_transfer() {
    let allowance = Arc::new(TcpKernelAllowance::new(2_097_152, 131_072, 16_384));
    assert_eq!(allowance.available(), 2_097_152);

    assert!(TcpKernelAllowance::reserve_arc(&allowance, 1_500_000, 1_000_000).is_none());
    assert_eq!(allowance.available(), 2_097_152);

    let zero = Arc::new(TcpKernelAllowance::new(0, 1, 0));
    assert!(TcpKernelAllowance::reserve_arc(&zero, 0, 0).is_none());
    assert!(TcpKernelAllowance::reserve_arc(&zero, 4096, 4096).is_none());

    let charge = TcpKernelAllowance::reserve_arc(&allowance, 65_536, 32_768).unwrap();
    assert_eq!(charge.bytes(), 98_304);
    assert_eq!(allowance.available(), 2_097_152 - 98_304);

    let mut opts = TcpOptions::defaults();
    opts.nodelay = false;
    opts.notsent_lowat = 16_384;
    opts.recv_bytes = 65_536;
    opts.send_bytes = 32_768;

    let (sock, _peer) = UnixStream::pair().unwrap();
    let mut source = Sockets::default();
    let src_key = source.insert(sock.into()).unwrap();
    source.set_tcp_state(src_key, TcpSocketState::new(opts, Some(charge)));
    assert_eq!(source.tcp_options(src_key), Some(opts));
    assert_eq!(source.tcp_charge_bytes(src_key), Some(98_304));

    let transfer = source.detach(src_key).unwrap();
    assert_eq!(allowance.available(), 2_097_152 - 98_304);

    let mut dest = Sockets::default();
    let _ = dest.poller().unwrap();
    let dst_key = dest.attach(transfer).unwrap();
    assert_eq!(dest.tcp_options(dst_key), Some(opts));
    assert_eq!(dest.tcp_charge_bytes(dst_key), Some(98_304));
    assert_eq!(allowance.available(), 2_097_152 - 98_304);

    let (r, w) = dest.split(dst_key);
    assert!(!dest.release(r));
    assert_eq!(allowance.available(), 2_097_152 - 98_304);
    assert!(dest.release(w));
    assert_eq!(allowance.available(), 2_097_152);

    let (sock2, _peer2) = UnixStream::pair().unwrap();
    let charge2 = TcpKernelAllowance::reserve_arc(&allowance, 0, 0).unwrap();
    assert_eq!(charge2.bytes(), 131_072 + 16_384);
    assert_eq!(allowance.available(), 2_097_152 - 147_456);
    let key2 = source.insert(sock2.into()).unwrap();
    source.set_tcp_state(
        key2,
        TcpSocketState::new(TcpOptions::defaults(), Some(charge2)),
    );
    let in_transit = source.detach(key2).unwrap();
    assert_eq!(allowance.available(), 2_097_152 - 147_456);
    drop(in_transit);
    assert_eq!(allowance.available(), 2_097_152);
}

#[test]
fn default_tcp_kernel_bytes_admits_high_concurrency_without_exhaustion() {
    use super::plan::NetworkSettings;

    const LINUX_DEFAULT_RECV: u64 = 131_072;
    const LINUX_DEFAULT_SEND: u64 = 16_384;
    const SIMULTANEOUS_SOCKETS: usize = 4_096;

    let default = NetworkSettings::read(b"host_v1.Network()").unwrap();
    let allowance = Arc::new(TcpKernelAllowance::new(
        default.tcp.kernel_bytes,
        LINUX_DEFAULT_RECV,
        LINUX_DEFAULT_SEND,
    ));

    let mut charges = Vec::with_capacity(SIMULTANEOUS_SOCKETS);
    for idx in 0..SIMULTANEOUS_SOCKETS {
        let charge = TcpKernelAllowance::reserve_arc(&allowance, 0, 0).unwrap_or_else(|| {
            panic!(
                "default host.tcp.kernel_bytes ({}) exhausted at socket {} (need > 1,200 simultaneous Linux sockets)",
                default.tcp.kernel_bytes,
                idx + 1,
            )
        });
        assert_eq!(charge.bytes(), LINUX_DEFAULT_RECV + LINUX_DEFAULT_SEND);
        charges.push(charge);
    }
    assert_eq!(charges.len(), SIMULTANEOUS_SOCKETS);
    let expected_charged =
        (SIMULTANEOUS_SOCKETS as u64) * (LINUX_DEFAULT_RECV + LINUX_DEFAULT_SEND);
    assert_eq!(
        allowance.available(),
        default.tcp.kernel_bytes - expected_charged
    );

    drop(charges);
    assert_eq!(allowance.available(), default.tcp.kernel_bytes);
}

// Bug caught: the host DSCP set defaulting past code 0, dropping the top code point 63, or
// admitting 64 (which a 64-bit set cannot hold) instead of refusing startup.
#[test]
fn udp_dscp_setting_is_an_exact_code_set() {
    use super::plan::{NetworkSettings, SettingsRefusal};

    let read = |text: &str| NetworkSettings::read(text.as_bytes()).map(|s| s.udp_dscp);
    assert_eq!(read("host_v1.Network()"), Ok(1));
    assert_eq!(read("host_v1.Network(net: Some(NetSettings()))"), Ok(1));
    assert_eq!(
        read("host_v1.Network(net: Some(NetSettings(udp_dscp: Some([46, 0, 63]))))"),
        Ok(1 | 1 << 46 | 1 << 63)
    );
    assert_eq!(
        read("host_v1.Network(net: Some(NetSettings(udp_dscp: Some([]))))"),
        Ok(0)
    );
    assert_eq!(
        read("host_v1.Network(net: Some(NetSettings(udp_dscp: Some([0, 64]))))"),
        Err(SettingsRefusal::Range {
            field: "host.net.udp_dscp",
            value: 64,
            min: 0,
            max: 63,
        })
    );
}

#[test]
fn timestamp_settings_parsing_and_bounds() {
    use super::plan::{NetworkSettings, SettingsRefusal, TimestampSettings};

    let default = NetworkSettings::read(b"host_v1.Network()").unwrap();
    assert_eq!(
        default.timestamps,
        TimestampSettings {
            hw_timestamps: false,
            tx_stamp_queue: 256,
            tx_stamp_batch: 64,
        }
    );

    let custom = NetworkSettings::read(
        b"host_v1.Network(net: Some(NetSettings(hw_timestamps: Some(true), tx_stamp_queue: Some(16), tx_stamp_batch: Some(256))))",
    )
    .unwrap();
    assert_eq!(
        custom.timestamps,
        TimestampSettings {
            hw_timestamps: true,
            tx_stamp_queue: 16,
            tx_stamp_batch: 256,
        }
    );

    assert_eq!(
        NetworkSettings::read(b"host_v1.Network(net: Some(NetSettings(tx_stamp_queue: Some(15))))",),
        Err(SettingsRefusal::Range {
            field: "host.net.tx_stamp_queue",
            value: 15,
            min: 16,
            max: 4096,
        })
    );
    assert_eq!(
        NetworkSettings::read(
            b"host_v1.Network(net: Some(NetSettings(tx_stamp_queue: Some(4097))))",
        ),
        Err(SettingsRefusal::Range {
            field: "host.net.tx_stamp_queue",
            value: 4097,
            min: 16,
            max: 4096,
        })
    );
    assert_eq!(
        NetworkSettings::read(b"host_v1.Network(net: Some(NetSettings(tx_stamp_batch: Some(0))))",),
        Err(SettingsRefusal::Range {
            field: "host.net.tx_stamp_batch",
            value: 0,
            min: 1,
            max: 256,
        })
    );
    assert_eq!(
        NetworkSettings::read(
            b"host_v1.Network(net: Some(NetSettings(tx_stamp_batch: Some(257))))",
        ),
        Err(SettingsRefusal::Range {
            field: "host.net.tx_stamp_batch",
            value: 257,
            min: 1,
            max: 256,
        })
    );
}

#[cfg(target_os = "linux")]
#[test]
fn linux_rx_tx_timestamps_epoll_and_uring_parity() {
    use hirsel_core_net::tcp_options::{
        StampQuality, TimestampConfig, TimestampDomain, TimestampMask, TxStage,
    };
    use std::{
        io::{Read, Write},
        net::{TcpListener, TcpStream},
        os::fd::AsRawFd,
    };

    const SO_TIMESTAMPING: i32 = 37;
    const SOF_RX_SW: u32 = (1 << 3) | (1 << 4);
    const SOF_OPT_ID_TSONLY: u32 = (1 << 7) | (1 << 11);
    const SOF_RX_HW: u32 = (1 << 2) | (1 << 4) | (1 << 6);

    fn set_ts(fd: i32, flags: u32) {
        let rc = unsafe {
            libc::setsockopt(
                fd,
                libc::SOL_SOCKET,
                SO_TIMESTAMPING,
                (&raw const flags).cast(),
                size_of::<u32>() as libc::socklen_t,
            )
        };
        assert_eq!(rc, 0, "setsockopt(SO_TIMESTAMPING) failed");
    }

    fn tcp_pair() -> (TcpStream, TcpStream) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let server =
            crate::loopback::accept_from_address(&listener, client.local_addr().unwrap()).unwrap();
        client.set_nonblocking(true).unwrap();
        server.set_nonblocking(true).unwrap();
        (client, server)
    }

    fn poll_once(sockets: &mut Sockets) {
        let _ = sockets.poll(Some(2_000_000), |_| {});
    }

    let mut pollers =
        vec![Poller::new_readiness_with(ReactorPlan::readiness(Fallback::Planned)).unwrap()];
    if let Ok(ring) = Uring::open_with(ReactorPlan::DEFAULT) {
        pollers.push(Poller::from_uring(ring));
    }

    for poller in pollers {
        let mut sockets = Sockets::default();
        sockets.poller = Some(poller);
        let set = sockets.shared_open();

        let (client, mut server) = tcp_pair();
        set_ts(client.as_raw_fd(), SOF_RX_SW | SOF_OPT_ID_TSONLY);
        let mut opts = TcpOptions::defaults();
        opts.stamps = Some(TimestampConfig {
            domain: TimestampDomain::Software,
            mask: TimestampMask {
                rx: true,
                tx_sched: true,
                tx_sw: true,
                tx_hw: false,
                tx_ack: true,
            },
        });
        let ckey = sockets.insert(client.into()).unwrap();
        sockets.set_tcp_state(ckey, TcpSocketState::new_accepted(opts, None));
        let (cr, cw) = sockets.split(ckey);
        sockets.shared_add(set, cr, 10).unwrap();
        sockets.shared_lend(set, cw, 10).unwrap();

        let (plain_c, mut plain_s) = tcp_pair();
        let pkey = sockets.insert(plain_c.into()).unwrap();
        sockets.set_tcp_state(pkey, TcpSocketState::new(TcpOptions::defaults(), None));
        let (pr, _pw) = sockets.split(pkey);
        sockets.shared_add(set, pr, 20).unwrap();

        assert_eq!(
            sockets.shared_send(cw, b"12345", &[]),
            SharedSent::Committed(5)
        );
        assert_eq!(
            sockets.shared_send_stamped(cw, b"01234", b"56789"),
            SharedSentStamped::Committed { len: 10, seq: 14 }
        );
        assert_eq!(
            sockets.shared_send_stamped(cw, b"abc", &[]),
            SharedSentStamped::Committed { len: 3, seq: 17 }
        );

        let mut peer_buf = [0u8; 64];
        let mut peer_got = 0;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while peer_got < 18 {
            assert!(std::time::Instant::now() < deadline);
            match server.read(&mut peer_buf[peer_got..]) {
                Ok(n) if n > 0 => peer_got += n,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    std::thread::sleep(std::time::Duration::from_millis(1));
                }
                other => panic!("unexpected peer read: {other:?}"),
            }
        }
        assert_eq!(&peer_buf[..18], b"123450123456789abc");

        let mut tx_stamps = Vec::new();
        while tx_stamps.len() < 6 {
            assert!(std::time::Instant::now() < deadline, "got {tx_stamps:?}");
            if let Some(st) = sockets.shared_tx_stamp(set) {
                tx_stamps.push(st);
            } else {
                poll_once(&mut sockets);
            }
        }
        assert!(
            tx_stamps
                .iter()
                .all(|s| s.key == 10 && s.domain == TimestampDomain::Software && s.ns > 0)
        );
        for expected_seq in [14u32, 17u32] {
            for stage in [TxStage::Sched, TxStage::Software, TxStage::Ack] {
                assert!(
                    tx_stamps
                        .iter()
                        .any(|s| s.seq == expected_seq && s.stage == stage),
                    "missing seq={expected_seq} stage={stage:?} in {tx_stamps:?}"
                );
            }
        }

        server.write_all(b"pong").unwrap();
        plain_s.write_all(b"plain").unwrap();
        let mut saw_stamped_rx = false;
        let mut saw_plain_rx = false;
        let mut rx_buf = [0u8; 64];
        while !(saw_stamped_rx && saw_plain_rx) {
            assert!(std::time::Instant::now() < deadline);
            match sockets.shared_take_stamped_with_credit(set, &mut rx_buf, |_| 64) {
                (SharedTaken::Bytes { key: 10, len }, stamp) => {
                    assert_eq!(&rx_buf[..len], b"pong");
                    let st = stamp.expect("RX stamp on stamped member");
                    assert_eq!(st.domain, TimestampDomain::Software);
                    assert_eq!(st.quality, StampQuality::Coalesced);
                    assert!(st.ns > 0);
                    saw_stamped_rx = true;
                }
                (SharedTaken::Bytes { key: 20, len }, stamp) => {
                    assert_eq!(&rx_buf[..len], b"plain");
                    assert_eq!(stamp, None);
                    saw_plain_rx = true;
                }
                (SharedTaken::Empty, _) => poll_once(&mut sockets),
                other => panic!("unexpected take: {other:?}"),
            }
        }

        sockets.shared_set_tx_stamp_limits(set, 2, 1);
        for _ in 0..5 {
            assert!(matches!(
                sockets.shared_send_stamped(cw, b"xy", &[]),
                SharedSentStamped::Committed { len: 2, .. }
            ));
        }
        let mut extra = [0u8; 32];
        let mut extra_got = 0;
        while extra_got < 10 {
            assert!(std::time::Instant::now() < deadline);
            match server.read(&mut extra[extra_got..]) {
                Ok(n) if n > 0 => extra_got += n,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    std::thread::sleep(std::time::Duration::from_millis(1));
                }
                other => panic!("unexpected peer read: {other:?}"),
            }
        }
        for _ in 0..25 {
            poll_once(&mut sockets);
        }
        assert!(
            sockets.shared_tx_stamps_dropped(set) > 0,
            "expected overflow drops with queue=2"
        );
        sockets.shared_unlend(cw);
        assert_eq!(sockets.shared_tx_stamp(set), None);
        sockets.shared_remove(cr);
        sockets.shared_remove(pr);

        let (hw_c, mut hw_s) = tcp_pair();
        set_ts(hw_c.as_raw_fd(), SOF_RX_HW);
        let mut hw_opts = TcpOptions::defaults();
        hw_opts.stamps = Some(TimestampConfig {
            domain: TimestampDomain::Hardware,
            mask: TimestampMask {
                rx: true,
                ..TimestampMask::default()
            },
        });
        let hkey = sockets.insert(hw_c.into()).unwrap();
        sockets.set_tcp_state(hkey, TcpSocketState::new(hw_opts, None));
        let (hr, _hw) = sockets.split(hkey);
        sockets.shared_add(set, hr, 30).unwrap();
        hw_s.write_all(b"hw").unwrap();
        let mut got_hw = false;
        while !got_hw {
            assert!(std::time::Instant::now() < deadline);
            match sockets.shared_take_stamped_with_credit(set, &mut rx_buf, |_| 64) {
                (SharedTaken::Bytes { key: 30, len }, stamp) => {
                    assert_eq!(&rx_buf[..len], b"hw");
                    let st = stamp.expect("Hardware RX stamp");
                    assert_eq!(st.domain, TimestampDomain::Hardware);
                    assert_eq!(st.quality, StampQuality::Unavailable);
                    assert_eq!(st.ns, 0);
                    got_hw = true;
                }
                (SharedTaken::Empty, _) => poll_once(&mut sockets),
                other => panic!("unexpected hardware take: {other:?}"),
            }
        }
        sockets.shared_remove(hr);
    }
}
