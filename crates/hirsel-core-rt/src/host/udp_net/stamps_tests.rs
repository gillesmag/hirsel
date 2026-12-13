//! `NET-1a` native UDP option and timestamp tests:
//! 1. Loopback UDP with `Stamps(clock, Software, { rx: true, .. })` delivers `Some(RxStamp { Software, Exact, ns > 0 })`.
//! 2. `tx_ack: true` on `UdpOptions` refused with `Other(22)` before issue.
//! 3. `busy_poll_us > host.net.busy_poll_us` and `Hardware` with `host.net.hw_timestamps = false` refused with `Exhausted` (zero kernel-buffer leak); `SocketCeiling` refuses with `Denied`.
//! 4. `Hardware` on loopback when `host.net.hw_timestamps = true` delivers `Some(RxStamp { Hardware, Unavailable, ns: 0 })` (no fallback to `ts[0]`).
use hirsel_core_net::tcp_options::{
    RxStamp, StampQuality, TimestampConfig, TimestampDomain, TimestampMask, UdpOptionsAbi,
};
use hirsel_rt_host::{
    entry::*,
    host_file::Files,
    udp_net::{
        abi::{
            hirsel_core_host_udp_bind, hirsel_core_host_udp_open, hirsel_core_host_udp_recv,
            hirsel_core_host_udp_send,
        },
        native::KernelAllowance,
    },
};
use hirsel_rt_kernel::{
    context, process,
    provider::{Buffer, IoError},
};
use hirsel_test_platform::process as test_process;

const CHILD_TEST: &str = "host::udp_net::stamps_tests::p3_s5_udp_child";
const EXHAUSTED: IoError = IoError { tag: 13, code: 0 };
const INVALID: IoError = IoError {
    tag: 8,
    code: libc::EINVAL as u32,
};

#[repr(C)]
#[derive(Clone, Copy)]
struct CoreAddr {
    ip: hirsel_core_net::Ip,
    port: u16,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct TestTxCarrier {
    case: u8,
    at: u64,
    len: u64,
    to: CoreAddr,
    ecn: u8,
    dscp: u8,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct TestStampCarrier {
    ns: u64,
    domain_or_none: u8,
    quality: u8,
    _pad: [u8; 6],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct TestPacketCarrier {
    case: u8,
    stamp: TestStampCarrier,
    at: u64,
    len: u64,
    peer: CoreAddr,
    truncated: bool,
    ecn: u8,
}

impl TestStampCarrier {
    fn to_option(self) -> Option<RxStamp> {
        if self.domain_or_none == 2 {
            return None;
        }
        Some(RxStamp {
            domain: TimestampDomain::from_tag(self.domain_or_none).unwrap(),
            quality: StampQuality::from_tag(self.quality).unwrap(),
            ns: self.ns,
        })
    }
}

fn run_child(law: &str, settings: Option<&str>) {
    let dir = tempfile::TempDir::new().unwrap();
    let mut cmd = test_process::command();
    cmd.arg("--nocapture").env("P3_S5_LAW", law);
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
fn p3_s5_udp_stamps_and_default_allowances_law() {
    run_child("default_allowances_and_sw_rx", None);
}

#[test]
fn p3_s5_udp_busy_poll_allowance_ceiling() {
    run_child(
        "busy_poll_ceiling",
        Some("host_v1.Network(net: Some(NetSettings(busy_poll_us: Some(50))))"),
    );
}

#[cfg(target_os = "linux")]
#[test]
fn p3_s5_udp_hw_timestamps_enabled_loopback_unavailable() {
    run_child(
        "hw_loopback_unavailable",
        Some("host_v1.Network(net: Some(NetSettings(hw_timestamps: Some(true))))"),
    );
}

#[test]
fn p3_s5_udp_child() {
    let Ok(law) = std::env::var("P3_S5_LAW") else {
        return;
    };
    let rules = [
        hirsel_core_net::Rule::parse("UdpBind 127.0.0.0/8 0-65535").unwrap(),
        hirsel_core_net::Rule::parse("UdpSend 127.0.0.0/8 0-65535").unwrap(),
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
            data: b"p3-s5".as_ptr(),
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
            "default_allowances_and_sw_rx" => run_default_and_sw_rx(&mut context, n, c),
            "busy_poll_ceiling" => run_busy_poll_ceiling(&mut context, n),
            #[cfg(target_os = "linux")]
            "hw_loopback_unavailable" => run_hw_loopback(&mut context, n, c),
            other => panic!("unknown P3_S5_LAW: {other}"),
        }

        files.close_all(&mut context);
        hirsel_core_os_process_free(owner.process);
    }
}

unsafe fn send_and_recv_one(
    context: *mut hirsel_rt_kernel::Context,
    sender: u64,
    receiver: u64,
    port: u16,
    payload: &[u8],
) -> TestPacketCarrier {
    unsafe {
        let tx = [TestTxCarrier {
            case: 0,
            at: 0,
            len: payload.len() as u64,
            to: CoreAddr {
                ip: hirsel_core_net::Ip::from(std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST)),
                port,
            },
            ecn: 0,
            dscp: 0,
        }];
        let tx_data = Buffer {
            data: payload.as_ptr().cast_mut(),
            len: payload.len(),
            capacity: payload.len(),
        };
        let tx_pkts = Buffer {
            data: tx.as_ptr().cast_mut().cast(),
            len: 1,
            capacity: 1,
        };
        let sent = hirsel_core_host_udp_send(context, sender, &tx_data, &tx_pkts, 0, 0, 0, 1);
        assert_eq!(sent.error, IoError::OK);
        assert_eq!(sent.value, 1);

        let mut rx_storage = vec![0u8; 64];
        let mut rx_data = Buffer {
            data: rx_storage.as_mut_ptr(),
            len: 0,
            capacity: rx_storage.len(),
        };
        let mut rx_pkts_storage = [TestPacketCarrier {
            case: 0,
            stamp: TestStampCarrier {
                ns: 0,
                domain_or_none: 2,
                quality: 0,
                _pad: [0; 6],
            },
            at: 0,
            len: 0,
            peer: CoreAddr {
                ip: hirsel_core_net::Ip::from(std::net::IpAddr::V4(
                    std::net::Ipv4Addr::UNSPECIFIED,
                )),
                port: 0,
            },
            truncated: false,
            ecn: 0,
        }; 1];
        let mut rx_pkts = Buffer {
            data: rx_pkts_storage.as_mut_ptr().cast(),
            len: 0,
            capacity: 1,
        };
        let got =
            hirsel_core_host_udp_recv(context, receiver, &mut rx_data, &mut rx_pkts, 0, 0, 0, 1);
        assert_eq!(got.error, IoError::OK);
        assert_eq!(got.value, 1);
        assert_eq!(rx_data.len, payload.len());
        assert_eq!(&rx_storage[..payload.len()], payload);
        rx_pkts_storage[0]
    }
}

unsafe fn run_default_and_sw_rx(context: *mut hirsel_rt_kernel::Context, n: u64, clock: u64) {
    unsafe {
        let allowance = KernelAllowance::configured().unwrap();
        let initial = allowance.available();

        // 1. tx_ack: true on UdpOptions refused with Other(22) before issue.
        let tx_ack = UdpOptionsAbi::encode_raw(
            4,
            1536,
            0,
            0,
            0,
            Some(TimestampConfig {
                domain: TimestampDomain::Software,
                mask: TimestampMask {
                    tx_ack: true,
                    ..TimestampMask::default()
                },
            }),
            clock,
        );
        let bad = hirsel_core_host_udp_open(context, n, false, &tx_ack, 1);
        assert_eq!(bad.error, INVALID);
        assert_eq!(allowance.available(), initial);

        // 2. busy_poll_us > host.net.busy_poll_us (default 0) refused with Exhausted.
        let busy = UdpOptionsAbi::encode_raw(4, 1536, 0, 0, 10, None, 0);
        let refused_busy = hirsel_core_host_udp_open(context, n, false, &busy, 1);
        assert_eq!(refused_busy.error, EXHAUSTED);
        assert_eq!(allowance.available(), initial);

        // 3. Hardware with default host.net.hw_timestamps = false refused with Exhausted.
        let hw = UdpOptionsAbi::encode_raw(
            4,
            1536,
            0,
            0,
            0,
            Some(TimestampConfig {
                domain: TimestampDomain::Hardware,
                mask: TimestampMask {
                    rx: true,
                    ..TimestampMask::default()
                },
            }),
            clock,
        );
        let refused_hw = hirsel_core_host_udp_bind(context, n, 0, 0, 0x7f000001, 0, &hw, 1);
        assert_eq!(refused_hw.error, EXHAUSTED);
        assert_eq!(allowance.available(), initial);

        // 4. Software RX stamped loopback delivers Some(RxStamp { Software, Exact, ns > 0 }).
        let sw = UdpOptionsAbi::encode_raw(
            4,
            1536,
            0,
            0,
            0,
            Some(TimestampConfig {
                domain: TimestampDomain::Software,
                mask: TimestampMask {
                    rx: true,
                    ..TimestampMask::default()
                },
            }),
            clock,
        );
        let plain = UdpOptionsAbi::encode_raw(4, 1536, 0, 0, 0, None, 0);
        let bound_sw = hirsel_core_host_udp_bind(context, n, 0, 0, 0x7f000001, 0, &sw, 1);
        assert_eq!(bound_sw.error, IoError::OK);
        let sender = hirsel_core_host_udp_open(context, n, false, &plain, 1);
        assert_eq!(sender.error, IoError::OK);
        let pkt = send_and_recv_one(
            context,
            sender.value,
            bound_sw.value,
            bound_sw.port,
            b"udp-sw",
        );
        let rx = pkt.stamp.to_option().expect("Software RX stamp missing");
        assert_eq!(rx.domain, TimestampDomain::Software);
        assert_eq!(rx.quality, StampQuality::Exact);
        assert!(rx.ns > 0);

        // 5. Unstamped loopback delivers None.
        let bound_plain = hirsel_core_host_udp_bind(context, n, 0, 0, 0x7f000001, 0, &plain, 1);
        assert_eq!(bound_plain.error, IoError::OK);
        let pkt_plain = send_and_recv_one(
            context,
            sender.value,
            bound_plain.value,
            bound_plain.port,
            b"plain",
        );
        assert_eq!(pkt_plain.stamp.to_option(), None);
    }
}

unsafe fn run_busy_poll_ceiling(context: *mut hirsel_rt_kernel::Context, n: u64) {
    unsafe {
        let over = UdpOptionsAbi::encode_raw(4, 1536, 0, 0, 51, None, 0);
        let refused = hirsel_core_host_udp_open(context, n, false, &over, 1);
        assert_eq!(refused.error, EXHAUSTED);
    }
}

#[cfg(target_os = "linux")]
unsafe fn run_hw_loopback(context: *mut hirsel_rt_kernel::Context, n: u64, clock: u64) {
    unsafe {
        let hw = UdpOptionsAbi::encode_raw(
            4,
            1536,
            0,
            0,
            0,
            Some(TimestampConfig {
                domain: TimestampDomain::Hardware,
                mask: TimestampMask {
                    rx: true,
                    ..TimestampMask::default()
                },
            }),
            clock,
        );
        let plain = UdpOptionsAbi::encode_raw(4, 1536, 0, 0, 0, None, 0);
        let bound_hw = hirsel_core_host_udp_bind(context, n, 0, 0, 0x7f000001, 0, &hw, 1);
        assert_eq!(bound_hw.error, IoError::OK);
        let sender = hirsel_core_host_udp_open(context, n, false, &plain, 1);
        assert_eq!(sender.error, IoError::OK);
        let pkt = send_and_recv_one(
            context,
            sender.value,
            bound_hw.value,
            bound_hw.port,
            b"udp-hw",
        );
        assert_eq!(
            pkt.stamp.to_option(),
            Some(RxStamp {
                domain: TimestampDomain::Hardware,
                quality: StampQuality::Unavailable,
                ns: 0,
            })
        );
    }
}
