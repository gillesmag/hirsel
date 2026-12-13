//! `NET-1a` native TCP timestamp tests (`Clock`-gated RX/TX timestamps,
//! `host.net.hw_timestamps`, `tx_stamp_queue` overflow, `recv_stamped` refusal, and domain purity).
#[cfg(not(target_os = "linux"))]
use hirsel_core_net::tcp_options::OPTION_UNSUPPORTED;
use hirsel_core_net::tcp_options::{
    RxStampAbi, TcpEffectiveOptionsAbi, TcpOptions, TcpOptionsAbi, TimestampConfig,
    TimestampDomain, TimestampMask,
};
#[cfg(target_os = "linux")]
use hirsel_core_net::tcp_options::{StampQuality, TxStage, TxStampAbi};
use hirsel_rt_host::{entry::*, host_file::Files, net::*};
use hirsel_rt_kernel::{
    context, process,
    provider::{Buffer, IoError},
};
use hirsel_rt_reactor::TcpKernelAllowance;
use hirsel_test_platform::process as test_process;

const CHILD_TEST: &str = "host::tcp_stamps_tests::p3_s3_child";
const EXHAUSTED: IoError = IoError { tag: 13, code: 0 };
const INVALID: IoError = IoError {
    tag: 8,
    code: libc::EINVAL as u32,
};
#[cfg(not(target_os = "linux"))]
const UNSUPPORTED: IoError = IoError {
    tag: 8,
    code: OPTION_UNSUPPORTED,
};

fn run_child(law: &str, settings: Option<&str>) {
    let dir = tempfile::TempDir::new().unwrap();
    let mut cmd = test_process::command();
    cmd.arg("--nocapture").env("P3_S3_LAW", law);
    if let Some(body) = settings {
        let path = dir.path().join("network.hcfg");
        std::fs::write(&path, body).unwrap();
        cmd.env("HIRSEL_NETWORK_SETTINGS", &path);
    } else {
        cmd.env_remove("HIRSEL_NETWORK_SETTINGS");
    }
    test_process::run_exactly(cmd, CHILD_TEST);
}

#[test]
fn p3_s3_law4_default_hw_refused_and_recv_stamped() {
    run_child("law4_default_and_recv_stamped", None);
}

#[test]
fn p3_s3_law4_hw_timestamps_enabled_domain_purity() {
    run_child(
        "law4_hw_enabled",
        Some("host_v1.Network(net: Some(NetSettings(hw_timestamps: Some(true))))"),
    );
}

#[test]
fn p3_s3_law4_shared_tx_stamp_queue_overflow_and_batch_cap() {
    run_child(
        "law4_tx_overflow",
        Some(
            "host_v1.Network(net: Some(NetSettings(tx_stamp_queue: Some(16), tx_stamp_batch: Some(4))))",
        ),
    );
}

#[test]
fn p3_s3_child() {
    let Ok(law) = std::env::var("P3_S3_LAW") else {
        return;
    };
    let rules = [
        hirsel_core_net::Rule::parse("Connect 127.0.0.0/8 1-65535").unwrap(),
        hirsel_core_net::Rule::parse("Listen 127.0.0.0/8 0-65535").unwrap(),
    ]
    .map(hirsel_core_net::RuleView::address);
    let config = OsConfig {
        root_limit: 1 << 20,
        grant_mask: GrantKind::Net.bit() | GrantKind::Clock.bit(),
        stdout_fd: 1,
        stderr_fd: 2,
        net_rules: rules.as_ptr(),
        net_rules_len: rules.len(),
        target: process::View {
            data: b"p3-s3".as_ptr(),
            len: 5,
        },
        ..OsConfig::default()
    };
    unsafe {
        let owner = hirsel_core_os_process_new(&config);
        assert!(!owner.process.is_null());
        let run = hirsel_core_os_process_config(owner.process);
        let mut context = context::new(1 << 20);
        let mut files = Files::default();
        context.host_files = files.handle().into();
        context.run = run;
        let n = hirsel_core_entry_grant(run, GrantKind::Net as u8, 0);
        let c = hirsel_core_entry_grant(run, GrantKind::Clock as u8, 0);

        match law.as_str() {
            "law4_default_and_recv_stamped" => run_default_and_recv_stamped(&mut context, n, c),
            "law4_hw_enabled" => run_hw_enabled(&mut context, n, c),
            "law4_tx_overflow" => run_tx_overflow(&mut context, &mut files, n, c),
            other => panic!("unknown P3_S3_LAW: {other}"),
        }

        files.close_all(&mut context);
        hirsel_core_os_process_free(owner.process);
    }
}

fn buf_from_vec(v: &mut Vec<u8>) -> Buffer {
    Buffer {
        data: v.as_mut_ptr(),
        len: v.len(),
        capacity: v.capacity(),
    }
}

unsafe fn run_default_and_recv_stamped(
    context: *mut hirsel_rt_kernel::Context,
    n: u64,
    clock: u64,
) {
    unsafe {
        let allowance = TcpKernelAllowance::configured().unwrap();
        let initial = allowance.available();

        // 1. Default `host.net.hw_timestamps = false` refuses Hardware with Exhausted and 0 leak.
        let mut hw = TcpOptions::defaults();
        hw.stamps = Some(TimestampConfig {
            domain: TimestampDomain::Hardware,
            mask: TimestampMask {
                rx: true,
                ..TimestampMask::default()
            },
        });
        let hw_abi = TcpOptionsAbi::encode(&hw, clock);
        let refused = hirsel_core_host_listen_with(context, n, 0, 0, 0x7f000001, 0, 8, &hw_abi, 1);
        assert_eq!(refused.error, EXHAUSTED);
        assert_eq!(allowance.available(), initial);

        // 2. Unstamped socket refuses `recv_stamped` with Other(22) before issue.
        let def_abi = TcpOptionsAbi::encode(&TcpOptions::defaults(), 0);
        let l_plain = hirsel_core_host_listen_with(context, n, 0, 0, 0x7f000001, 0, 8, &def_abi, 1);
        assert_eq!(l_plain.error, IoError::OK);
        let c_plain = hirsel_core_host_connect_with(
            context,
            n,
            0,
            0,
            0x7f000001,
            l_plain.port,
            &def_abi,
            0,
            0,
            0,
            1,
        );
        assert_eq!(c_plain.error, IoError::OK);
        let a_plain = hirsel_core_host_accept(context, l_plain.value, 0, 0, 0, 1);
        assert_eq!(a_plain.error, IoError::OK);
        let split_plain = hirsel_core_net_split(context, a_plain.value, 1);
        assert_eq!(split_plain.error, IoError::OK);
        let mut storage = Vec::with_capacity(64);
        let mut rx_buf = buf_from_vec(&mut storage);
        let mut stamp_out = RxStampAbi::default();
        let bad = hirsel_core_host_recv_stamped(
            context,
            split_plain.value,
            &mut rx_buf,
            64,
            0,
            0,
            0,
            &mut stamp_out,
            1,
        );
        assert_eq!(bad.error, INVALID);
        hirsel_core_socket_drop(context, split_plain.value);
        hirsel_core_socket_drop(context, split_plain.written);
        hirsel_core_socket_drop(context, c_plain.value);
        hirsel_core_socket_drop(context, l_plain.value);

        // 3. Software RX+TX stamped loopback: recv_stamped delivers Some(Coalesced) then Ok((0, None)) on EOF.
        let mut sw = TcpOptions::defaults();
        sw.stamps = Some(TimestampConfig {
            domain: TimestampDomain::Software,
            mask: TimestampMask {
                rx: true,
                tx_sched: true,
                tx_sw: true,
                tx_hw: false,
                tx_ack: true,
            },
        });
        let sw_abi = TcpOptionsAbi::encode(&sw, clock);
        let l = hirsel_core_host_listen_with(context, n, 0, 0, 0x7f000001, 0, 8, &sw_abi, 1);
        #[cfg(not(target_os = "linux"))]
        {
            assert_eq!(l.error, UNSUPPORTED);
            return;
        }
        #[cfg(target_os = "linux")]
        {
            assert_eq!(l.error, IoError::OK);
            let c = hirsel_core_host_connect_with(
                context, n, 0, 0, 0x7f000001, l.port, &sw_abi, 0, 0, 0, 1,
            );
            assert_eq!(c.error, IoError::OK);
            let a = hirsel_core_host_accept(context, l.value, 0, 0, 0, 1);
            assert_eq!(a.error, IoError::OK);

            // `net.tcp_options` reflects stamps config on both client and accepted socket.
            for sock in [c.value, a.value] {
                let mut eff = TcpEffectiveOptionsAbi::default();
                assert_eq!(
                    hirsel_core_net_tcp_options(context, sock, &mut eff, 1).error,
                    IoError::OK
                );
                assert_eq!(eff.decode().unwrap().stamps, sw.stamps);
            }

            let cs = hirsel_core_net_split(context, c.value, 1);
            let as_ = hirsel_core_net_split(context, a.value, 1);
            let payload = b"stamped-hello";
            let prefix = Buffer {
                data: payload.as_ptr().cast_mut(),
                len: payload.len(),
                capacity: payload.len(),
            };
            let empty = empty_buffer();
            let sent = hirsel_core_host_send_pair(context, cs.written, &prefix, &empty, 0, 0, 0, 1);
            assert_eq!(sent.error, IoError::OK);
            assert_eq!(sent.value as usize, payload.len());

            let mut storage = Vec::with_capacity(64);
            let mut rx_buf = buf_from_vec(&mut storage);
            let mut stamp_out = RxStampAbi::default();
            let got = hirsel_core_host_recv_stamped(
                context,
                as_.value,
                &mut rx_buf,
                64,
                0,
                0,
                0,
                &mut stamp_out,
                1,
            );
            assert_eq!(got.error, IoError::OK);
            assert_eq!(got.value as usize, payload.len());
            assert_eq!(rx_buf.len, payload.len());
            let stamp = stamp_out
                .decode()
                .unwrap()
                .expect("expected Software RxStamp");
            assert_eq!(stamp.domain, TimestampDomain::Software);
            assert_eq!(stamp.quality, StampQuality::Coalesced);
            assert!(stamp.ns > 1_000_000_000_000_000_000);

            // Drop client write half -> server EOF returns Ok((0, None)).
            hirsel_core_socket_drop(context, cs.written);
            let mut eof_storage = Vec::with_capacity(64);
            let mut eof_buf = buf_from_vec(&mut eof_storage);
            let mut eof_stamp = RxStampAbi::default();
            let eof = hirsel_core_host_recv_stamped(
                context,
                as_.value,
                &mut eof_buf,
                64,
                0,
                0,
                0,
                &mut eof_stamp,
                1,
            );
            assert_eq!(eof.error, IoError::OK);
            assert_eq!(eof.value, 0);
            assert_eq!(eof_stamp.decode().unwrap(), None);

            hirsel_core_socket_drop(context, cs.value);
            hirsel_core_socket_drop(context, as_.value);
            hirsel_core_socket_drop(context, as_.written);
            hirsel_core_socket_drop(context, l.value);
        }
    }
}

unsafe fn run_hw_enabled(context: *mut hirsel_rt_kernel::Context, n: u64, clock: u64) {
    unsafe {
        let mut hw = TcpOptions::defaults();
        hw.stamps = Some(TimestampConfig {
            domain: TimestampDomain::Hardware,
            mask: TimestampMask {
                rx: true,
                ..TimestampMask::default()
            },
        });
        let hw_abi = TcpOptionsAbi::encode(&hw, clock);
        let l = hirsel_core_host_listen_with(context, n, 0, 0, 0x7f000001, 0, 8, &hw_abi, 1);
        #[cfg(not(target_os = "linux"))]
        {
            assert_eq!(l.error, UNSUPPORTED);
            return;
        }
        #[cfg(target_os = "linux")]
        {
            assert_eq!(l.error, IoError::OK);
            let c = hirsel_core_host_connect_with(
                context, n, 0, 0, 0x7f000001, l.port, &hw_abi, 0, 0, 0, 1,
            );
            assert_eq!(c.error, IoError::OK);
            let a = hirsel_core_host_accept(context, l.value, 0, 0, 0, 1);
            assert_eq!(a.error, IoError::OK);
            let cs = hirsel_core_net_split(context, c.value, 1);
            let as_ = hirsel_core_net_split(context, a.value, 1);
            let msg = b"hw-loop";
            let prefix = Buffer {
                data: msg.as_ptr().cast_mut(),
                len: msg.len(),
                capacity: msg.len(),
            };
            let empty = empty_buffer();
            assert_eq!(
                hirsel_core_host_send_pair(context, cs.written, &prefix, &empty, 0, 0, 0, 1).error,
                IoError::OK
            );
            let mut storage = Vec::with_capacity(64);
            let mut rx_buf = buf_from_vec(&mut storage);
            let mut stamp_out = RxStampAbi::default();
            let got = hirsel_core_host_recv_stamped(
                context,
                as_.value,
                &mut rx_buf,
                64,
                0,
                0,
                0,
                &mut stamp_out,
                1,
            );
            assert_eq!(got.error, IoError::OK);
            assert_eq!(got.value as usize, msg.len());
            // Loopback has no NIC PHC: domain-pure Hardware returns Unavailable, ns == 0.
            let stamp = stamp_out
                .decode()
                .unwrap()
                .expect("expected Hardware RxStamp");
            assert_eq!(stamp.domain, TimestampDomain::Hardware);
            assert_eq!(stamp.quality, StampQuality::Unavailable);
            assert_eq!(stamp.ns, 0);

            hirsel_core_socket_drop(context, cs.value);
            hirsel_core_socket_drop(context, cs.written);
            hirsel_core_socket_drop(context, as_.value);
            hirsel_core_socket_drop(context, as_.written);
            hirsel_core_socket_drop(context, l.value);
        }
    }
}

unsafe fn run_tx_overflow(
    context: *mut hirsel_rt_kernel::Context,
    files: &mut Files,
    n: u64,
    clock: u64,
) {
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (context, files, n, clock);
        return;
    }
    #[cfg(target_os = "linux")]
    unsafe {
        let mut sw = TcpOptions::defaults();
        sw.stamps = Some(TimestampConfig {
            domain: TimestampDomain::Software,
            mask: TimestampMask {
                rx: true,
                tx_sched: true,
                tx_sw: true,
                tx_hw: false,
                tx_ack: true,
            },
        });
        let sw_abi = TcpOptionsAbi::encode(&sw, clock);
        let l = hirsel_core_host_listen_with(context, n, 0, 0, 0x7f000001, 0, 8, &sw_abi, 1);
        assert_eq!(l.error, IoError::OK);
        let c = hirsel_core_host_connect_with(
            context, n, 0, 0, 0x7f000001, l.port, &sw_abi, 0, 0, 0, 1,
        );
        assert_eq!(c.error, IoError::OK);
        let a = hirsel_core_host_accept(context, l.value, 0, 0, 0, 1);
        assert_eq!(a.error, IoError::OK);

        let cs = hirsel_core_net_split(context, c.value, 1);
        let as_ = hirsel_core_net_split(context, a.value, 1);

        let set = files.sockets.shared_open();
        files.sockets.shared_add(set, cs.value, 77).unwrap();
        files.sockets.shared_lend(set, cs.written, 77).unwrap();
        files.sockets.shared_add(set, as_.value, 88).unwrap();

        // Queue cap is 16 and batch cap is 4 (from HIRSEL_NETWORK_SETTINGS).
        // Send 12 stamped bursts (36 TX stamps) without draining TX stamps -> must overflow cleanly!
        let mut seqs = Vec::new();
        for i in 0..12u32 {
            match files.sockets.shared_send_stamped(cs.written, b"ab", b"cd") {
                hirsel_rt_reactor::SharedSentStamped::Committed { len, seq } => {
                    assert_eq!(len, 4);
                    assert_eq!(seq, (i + 1) * 4 - 1);
                    seqs.push(seq);
                }
                other => panic!("unexpected stamped send: {other:?}"),
            }
        }

        // Drain server reads so ACKs arrive, and pump poller turns to exercise batch=4 & queue=16!
        let mut read_total = 0usize;
        let mut rx_buf = [0u8; 64];
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while read_total < 48 {
            assert!(std::time::Instant::now() < deadline);
            match files
                .sockets
                .shared_take_stamped_with_credit(set, &mut rx_buf, |_| 64)
            {
                (hirsel_rt_reactor::SharedTaken::Bytes { key: 88, len }, stamp) => {
                    read_total += len;
                    let st = stamp.expect("RX stamp");
                    assert_eq!(st.domain, TimestampDomain::Software);
                    assert_eq!(st.quality, StampQuality::Coalesced);
                }
                (hirsel_rt_reactor::SharedTaken::Empty, _) => {
                    let _ = files.sockets.poll(Some(2_000_000), |_| {});
                }
                other => panic!("unexpected take: {other:?}"),
            }
        }
        for _ in 0..30 {
            let _ = files.sockets.poll(Some(2_000_000), |_| {});
        }
        let dropped = files.sockets.shared_tx_stamps_dropped(set);
        assert!(
            dropped > 0,
            "expected shared_tx_stamps_dropped > 0 with tx_stamp_queue=16 and 36 stamps"
        );
        let mut kept = Vec::new();
        while let Some(st) = files.sockets.shared_tx_stamp(set) {
            assert_eq!(st.key, 77);
            assert!(matches!(
                st.stage,
                TxStage::Sched | TxStage::Software | TxStage::Ack
            ));
            let abi = TxStampAbi::encode(st);
            assert_eq!(abi.decode(), Some(st));
            kept.push(st);
        }
        assert_eq!(kept.len(), 16, "ring cap must hold exactly 16 entries");

        // Socket must remain open and usable after overflow + EPOLLERR draining.
        let tail_send = files.sockets.shared_send_stamped(cs.written, b"ok", &[]);
        assert_eq!(
            tail_send,
            hirsel_rt_reactor::SharedSentStamped::Committed { len: 2, seq: 49 }
        );
        files.sockets.shared_close(set);
        hirsel_core_socket_drop(context, as_.written);
        hirsel_core_socket_drop(context, l.value);
    }
}
