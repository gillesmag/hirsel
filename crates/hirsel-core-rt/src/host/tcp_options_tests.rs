//! `NET-1a` native TCP option tests: crossing and inherited `LISTEN_FDS`.
use hirsel_core_net::tcp_options::{
    OPTION_UNSUPPORTED, TcpEffectiveOptionsAbi, TcpKeepalive, TcpOptions, TcpOptionsAbi,
    TimestampConfig, TimestampDomain, TimestampMask,
};
use hirsel_rt_host::{entry::*, host_file::Files, net::*};
use hirsel_rt_kernel::{context, process, provider::IoError};
use hirsel_rt_reactor::TcpKernelAllowance;
use hirsel_test_platform::process as test_process;
use std::{fs::File, os::unix::net::UnixStream};

const CHILD_TEST: &str = "host::tcp_options_tests::p3_s1_child";
const EXHAUSTED: IoError = IoError { tag: 13, code: 0 };

fn run_child(law: &str, settings: Option<&str>) {
    let dir = tempfile::TempDir::new().unwrap();
    let mut cmd = test_process::command();
    cmd.arg("--nocapture").env("P3_S1_LAW", law);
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
fn p3_s1_law1_defaults_custom_roundtrip_and_live_updates() {
    run_child("law1_roundtrip", None);
}

#[test]
fn p3_s1_law2_kernel_bytes_busy_poll_and_crossing_refund() {
    run_child(
        "law2_budget_and_crossing",
        Some(
            "host_v1.Network(net: Some(NetSettings(busy_poll_us: Some(50))), tcp: Some(TcpSettings(kernel_bytes: Some(2097152))))",
        ),
    );
}

#[test]
fn p3_s1_law2_default_busy_poll_zero_and_above_rmem_max_refused() {
    run_child("law2_defaults_and_clamp", None);
}

#[test]
fn p3_s1_law2_zero_kernel_bytes_disables_native_tcp() {
    run_child(
        "law2_zero_kernel_bytes",
        Some("host_v1.Network(tcp: Some(TcpSettings(kernel_bytes: Some(0))))"),
    );
}

#[test]
fn p3_s1_law2_inherited_listener_verifies_buffers_and_propagates_options() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let mut cmd = crate::net_tests::inherited_child(&listener, "handover");
    cmd.env("P3_S1_LAW", "law2_inherited_listener")
        .env_remove("HIRSEL_NETWORK_SETTINGS");
    test_process::run_exactly(cmd, CHILD_TEST);
    drop(listener);
}

#[test]
fn p3_s1_law3_monotone_socket_ceiling() {
    let rule = hirsel_core_net::GrantRule::parse("Connect 127.0.0.0/8 1-65535").unwrap();
    let mut os = hirsel_rt_host::os::OsProvider::new(
        File::create("/dev/null").unwrap().into(),
        File::create("/dev/null").unwrap().into(),
    );
    let provider = os.provider();
    let rules = Rules {
        data: &rule,
        len: 1,
        ceiling: None,
    };
    let mut files = Files::default();
    let net_grant = files
        .registry
        .grant(provider, (&rules as *const Rules) as u64);
    let mut context = context::new(4096);
    context.host_files = files.handle().into();
    unsafe {
        let mut tuned = TcpOptions::defaults();
        tuned.notsent_lowat = 16_384;
        let abi = TcpOptionsAbi::encode(&tuned, 0);

        // CAP-7 narrowing with strict SocketCeiling refuses tuned TcpOptions with Denied before issue.
        let b = hirsel_core_net_narrow_begin(&mut context, net_grant, 1).value;
        assert_eq!(
            hirsel_core_net_narrow(&mut context, b, 0, 0, 0, 0x7f000001, 32, 0, 1, 65535, 1).error,
            IoError::OK
        );
        assert_eq!(
            hirsel_core_net_narrow_ceiling(&mut context, b, 0, 0, 0, 0, 0, 1).error,
            IoError::OK
        );
        let strict = hirsel_core_net_narrow_end(&mut context, b, 1);
        assert_eq!(strict.error, IoError::OK);

        // Re-narrowing without SocketCeiling or with larger values never widens parent ceiling.
        let b2 = hirsel_core_net_narrow_begin(&mut context, strict.value, 1).value;
        assert_eq!(
            hirsel_core_net_narrow(&mut context, b2, 0, 0, 0, 0x7f000001, 32, 0, 1, 65535, 1).error,
            IoError::OK
        );
        let strict_child = hirsel_core_net_narrow_end(&mut context, b2, 1);
        assert_eq!(strict_child.error, IoError::OK);

        let b3 = hirsel_core_net_narrow_begin(&mut context, strict_child.value, 1).value;
        assert_eq!(
            hirsel_core_net_narrow(&mut context, b3, 0, 0, 0, 0x7f000001, 32, 0, 1, 65535, 1).error,
            IoError::OK
        );
        assert_eq!(
            hirsel_core_net_narrow_ceiling(&mut context, b3, 65536, 65536, 50, 7, u64::MAX, 1)
                .error,
            IoError::OK
        );
        let still_strict = hirsel_core_net_narrow_end(&mut context, b3, 1);
        assert_eq!(still_strict.error, IoError::OK);

        let denied = hirsel_core_host_connect_with(
            &mut context,
            still_strict.value,
            0,
            0,
            0x7f000001,
            80,
            &abi,
            0,
            0,
            0,
            1,
        );
        assert_eq!(denied.error, IoError { tag: 1, code: 0 });

        // Default `host.net.hw_timestamps = false` refuses Hardware timestamps with Exhausted.
        let mut hw_stamped = TcpOptions::defaults();
        hw_stamped.stamps = Some(TimestampConfig {
            domain: TimestampDomain::Hardware,
            mask: TimestampMask {
                rx: true,
                ..TimestampMask::default()
            },
        });
        let hw_abi = TcpOptionsAbi::encode(&hw_stamped, 0);
        let refused_hw = hirsel_core_host_connect_with(
            &mut context,
            net_grant,
            0,
            0,
            0x7f000001,
            80,
            &hw_abi,
            0,
            0,
            0,
            1,
        );
        assert_eq!(refused_hw.error, EXHAUSTED);
        files.close_all(&mut context);
    }
}

#[test]
fn p3_s1_child() {
    let Ok(law) = std::env::var("P3_S1_LAW") else {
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
            data: b"p3-s1".as_ptr(),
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

        match law.as_str() {
            "law1_roundtrip" => run_law1(&mut context, &mut files, n),
            "law2_budget_and_crossing" => run_law2_budget(&mut context, &mut files, n),
            "law2_defaults_and_clamp" => run_law2_defaults_and_clamp(&mut context, n),
            "law2_zero_kernel_bytes" => run_law2_zero_kernel_bytes(&mut context, n),
            "law2_inherited_listener" => run_law2_inherited_listener(&mut context, n),
            other => panic!("unknown P3_S1_LAW: {other}"),
        }

        files.close_all(&mut context);
        hirsel_core_os_process_free(owner.process);
    }
}

unsafe fn read_effective(
    context: *mut hirsel_rt_kernel::Context,
    key: u64,
) -> hirsel_core_net::tcp_options::TcpEffectiveOptions {
    let mut abi = TcpEffectiveOptionsAbi::default();
    let out = unsafe { hirsel_core_net_tcp_options(context, key, &mut abi, 1) };
    assert_eq!(out.error, IoError::OK);
    abi.decode().expect("valid TcpEffectiveOptionsAbi")
}

unsafe fn run_law1(context: *mut hirsel_rt_kernel::Context, files: &mut Files, n: u64) {
    unsafe {
        // 1. Default options roundtrip: nodelay == true, notsent_lowat == 0.
        let def_abi = TcpOptionsAbi::encode(&TcpOptions::defaults(), 0);
        let l_def = hirsel_core_host_listen_with(context, n, 0, 0, 0x7f000001, 0, 8, &def_abi, 1);
        assert_eq!(l_def.error, IoError::OK);
        let c_def = hirsel_core_host_connect_with(
            context, n, 0, 0, 0x7f000001, l_def.port, &def_abi, 0, 0, 0, 1,
        );
        assert_eq!(c_def.error, IoError::OK);
        let a_def = hirsel_core_host_accept(context, l_def.value, 0, 0, 0, 1);
        assert_eq!(a_def.error, IoError::OK);

        for sock in [c_def.value, a_def.value] {
            let eff = read_effective(context, sock);
            assert!(eff.nodelay);
            assert_eq!(eff.notsent_lowat, 0);
            assert_eq!(eff.keepalive, None);
            assert_eq!(eff.user_timeout_ms, 0);
            assert_eq!(eff.recv_bytes_requested, 0);
            assert_eq!(eff.send_bytes_requested, 0);
            assert_eq!(eff.busy_poll_us, 0);
            assert_eq!(eff.stamps, None);
            assert_eq!(eff.quick_ack_supported, cfg!(target_os = "linux"));
        }
        hirsel_core_socket_drop(context, c_def.value);
        hirsel_core_socket_drop(context, a_def.value);
        hirsel_core_socket_drop(context, l_def.value);

        // 2. Custom TcpOptions roundtrip on both client and listener-accepted sockets.
        let mut custom = TcpOptions::defaults();
        custom.nodelay = false;
        custom.notsent_lowat = 16_384;
        custom.keepalive = Some(TcpKeepalive {
            idle_s: 30,
            interval_s: 5,
            count: 3,
        });
        #[cfg(target_os = "linux")]
        {
            custom.user_timeout_ms = 5_000;
            custom.quick_ack = true;
        }
        custom.recv_bytes = 65_536;
        custom.send_bytes = 65_536;
        let custom_abi = TcpOptionsAbi::encode(&custom, 0);

        let l = hirsel_core_host_listen_with(context, n, 0, 0, 0x7f000001, 0, 8, &custom_abi, 1);
        assert_eq!(l.error, IoError::OK);
        let c = hirsel_core_host_connect_with(
            context,
            n,
            0,
            0,
            0x7f000001,
            l.port,
            &custom_abi,
            0,
            0,
            0,
            1,
        );
        assert_eq!(c.error, IoError::OK);
        let a = hirsel_core_host_accept(context, l.value, 0, 0, 0, 1);
        assert_eq!(a.error, IoError::OK);

        for sock in [c.value, a.value] {
            let eff = read_effective(context, sock);
            assert!(!eff.nodelay);
            assert_eq!(eff.notsent_lowat, 16_384);
            assert_eq!(eff.keepalive, custom.keepalive);
            assert_eq!(eff.user_timeout_ms, custom.user_timeout_ms);
            assert_eq!(eff.recv_bytes_requested, 65_536);
            assert_eq!(eff.send_bytes_requested, 65_536);
            #[cfg(target_os = "linux")]
            {
                assert!(eff.recv_bytes_actual >= 2 * 65_536);
                assert!(eff.send_bytes_actual >= 2 * 65_536);
            }
            #[cfg(not(target_os = "linux"))]
            {
                assert!(eff.recv_bytes_actual >= 65_536);
                assert!(eff.send_bytes_actual >= 65_536);
            }
        }

        // 3. Live single-field updates (`tcp_set_option`) + `tcp_quick_ack` on split ReadHalf.
        assert_eq!(
            hirsel_core_host_tcp_set_option(context, c.value, 0, 1, 0, 0, 1).error,
            IoError::OK
        ); // Nodelay(true)
        assert_eq!(
            hirsel_core_host_tcp_set_option(context, c.value, 2, 0, 0, 0, 1).error,
            IoError::OK
        ); // Keepalive(None)
        assert_eq!(
            hirsel_core_host_tcp_set_option(context, c.value, 5, 8_192, 0, 0, 1).error,
            IoError::OK
        ); // NotsentLowat(8192)
        #[cfg(target_os = "linux")]
        assert_eq!(
            hirsel_core_host_tcp_set_option(context, c.value, 4, 1_500, 0, 0, 1).error,
            IoError::OK
        ); // UserTimeoutMs(1500)

        let split = hirsel_core_net_split(context, c.value, 1);
        assert_eq!(split.error, IoError::OK);
        let qa = hirsel_core_host_tcp_quick_ack(context, split.value, 1);
        #[cfg(target_os = "linux")]
        assert_eq!(qa.error, IoError::OK);
        #[cfg(not(target_os = "linux"))]
        assert_eq!(
            qa.error,
            IoError {
                tag: 8,
                code: OPTION_UNSUPPORTED
            }
        );
        let rejoined = hirsel_core_net_join(context, split.value, split.written, 1);
        assert_eq!(rejoined.error, IoError::OK);

        let updated = read_effective(context, rejoined.value);
        assert!(updated.nodelay);
        assert_eq!(updated.keepalive, None);
        assert_eq!(updated.notsent_lowat, 8_192);
        #[cfg(target_os = "linux")]
        assert_eq!(updated.user_timeout_ms, 1_500);

        // 4. Non-TCP descriptor (Unix stream) refuses tcp_options / tcp_set_option / tcp_quick_ack.
        let (unix_a, _unix_b) = UnixStream::pair().unwrap();
        let unix_key = files.sockets.insert(unix_a.into()).unwrap();
        let mut eff_abi = TcpEffectiveOptionsAbi::default();
        assert_eq!(
            hirsel_core_net_tcp_options(context, unix_key, &mut eff_abi, 1).error,
            IoError {
                tag: 8,
                code: OPTION_UNSUPPORTED
            }
        );
        assert_eq!(
            hirsel_core_host_tcp_set_option(context, unix_key, 0, 1, 0, 0, 1).error,
            IoError {
                tag: 8,
                code: OPTION_UNSUPPORTED
            }
        );
        hirsel_core_socket_drop(context, unix_key);

        hirsel_core_socket_drop(context, rejoined.value);
        hirsel_core_socket_drop(context, a.value);
        hirsel_core_socket_drop(context, l.value);
    }
}

unsafe fn run_law2_budget(context: *mut hirsel_rt_kernel::Context, files: &mut Files, n: u64) {
    unsafe {
        let allowance = TcpKernelAllowance::configured().unwrap();
        assert_eq!(allowance.limit(), 2_097_152);
        assert_eq!(allowance.available(), 2_097_152);

        // 1. Over-budget buffer request returns Exhausted with 0 leaked reservation.
        let mut huge = TcpOptions::defaults();
        huge.recv_bytes = 1_500_000;
        huge.send_bytes = 1_000_000;
        let huge_abi = TcpOptionsAbi::encode(&huge, 0);
        let refused =
            hirsel_core_host_listen_with(context, n, 0, 0, 0x7f000001, 0, 8, &huge_abi, 1);
        assert_eq!(refused.error, EXHAUSTED);
        assert_eq!(allowance.available(), 2_097_152);

        // 2. busy_poll_us = 51 exceeds configured ceiling 50 -> Exhausted with 0 leaked reservation.
        let mut over_poll = TcpOptions::defaults();
        over_poll.busy_poll_us = 51;
        let over_abi = TcpOptionsAbi::encode(&over_poll, 0);
        let refused_poll =
            hirsel_core_host_listen_with(context, n, 0, 0, 0x7f000001, 0, 8, &over_abi, 1);
        assert_eq!(refused_poll.error, EXHAUSTED);
        assert_eq!(allowance.available(), 2_097_152);

        // 3. busy_poll_us = 50 succeeds on Linux (reads back 50) or OPTION_UNSUPPORTED on Darwin.
        let mut ok_poll = TcpOptions::defaults();
        ok_poll.busy_poll_us = 50;
        ok_poll.recv_bytes = 65_536;
        ok_poll.send_bytes = 65_536;
        let ok_abi = TcpOptionsAbi::encode(&ok_poll, 0);
        let l = hirsel_core_host_listen_with(context, n, 0, 0, 0x7f000001, 0, 8, &ok_abi, 1);
        #[cfg(target_os = "linux")]
        {
            assert_eq!(l.error, IoError::OK);
            assert_eq!(allowance.available(), 2_097_152 - 131_072);
            let c = hirsel_core_host_connect_with(
                context, n, 0, 0, 0x7f000001, l.port, &ok_abi, 0, 0, 0, 1,
            );
            assert_eq!(c.error, IoError::OK);
            let a = hirsel_core_host_accept(context, l.value, 0, 0, 0, 1);
            assert_eq!(a.error, IoError::OK);
            assert_eq!(allowance.available(), 2_097_152 - 3 * 131_072);

            let eff = read_effective(context, a.value);
            assert_eq!(eff.busy_poll_us, 50);

            // Cross the accepted socket to a second Unit's Files and verify single exact refund.
            let transfer = files.sockets.detach(a.value).unwrap();
            assert_eq!(allowance.available(), 2_097_152 - 3 * 131_072);

            let mut dest_files = Files::default();
            let _ = dest_files.sockets.poller().unwrap();
            let dst_key = dest_files.sockets.attach(transfer).unwrap();
            assert_eq!(dest_files.sockets.tcp_options(dst_key), Some(ok_poll));
            assert_eq!(allowance.available(), 2_097_152 - 3 * 131_072);
            assert!(dest_files.sockets.release(dst_key));
            assert_eq!(allowance.available(), 2_097_152 - 2 * 131_072);

            hirsel_core_socket_drop(context, c.value);
            hirsel_core_socket_drop(context, l.value);
            assert_eq!(allowance.available(), 2_097_152);
        }
        #[cfg(not(target_os = "linux"))]
        {
            assert_eq!(
                l.error,
                IoError {
                    tag: 8,
                    code: OPTION_UNSUPPORTED
                }
            );
            assert_eq!(allowance.available(), 2_097_152);
        }
    }
}

unsafe fn run_law2_defaults_and_clamp(context: *mut hirsel_rt_kernel::Context, n: u64) {
    unsafe {
        let allowance = TcpKernelAllowance::configured().unwrap();
        assert_eq!(allowance.limit(), 2_147_483_648);
        let initial = allowance.available();

        // 1. Default host.net.busy_poll_us == 0 refuses any busy_poll_us > 0 with Exhausted.
        let mut poll = TcpOptions::defaults();
        poll.busy_poll_us = 1;
        let poll_abi = TcpOptionsAbi::encode(&poll, 0);
        let out = hirsel_core_host_listen_with(context, n, 0, 0, 0x7f000001, 0, 8, &poll_abi, 1);
        assert_eq!(out.error, EXHAUSTED);
        assert_eq!(allowance.available(), initial);

        // 2. Above kernel rmem_max (while still under 2 GiB allowance) refuses Exhausted, never clamps.
        #[cfg(target_os = "linux")]
        {
            let rmem_max: u64 = std::fs::read_to_string("/proc/sys/net/core/rmem_max")
                .unwrap()
                .trim()
                .parse()
                .unwrap();
            let over_rmem = rmem_max.saturating_add(65_536);
            if over_rmem < 100_000_000 && over_rmem <= i32::MAX as u64 {
                let mut clamped = TcpOptions::defaults();
                clamped.recv_bytes = over_rmem as u32;
                let clamped_abi = TcpOptionsAbi::encode(&clamped, 0);
                let out = hirsel_core_host_listen_with(
                    context,
                    n,
                    0,
                    0,
                    0x7f000001,
                    0,
                    8,
                    &clamped_abi,
                    1,
                );
                assert_eq!(
                    out.error, EXHAUSTED,
                    "buffer above rmem_max ({rmem_max}) must refuse Exhausted, never clamp"
                );
                assert_eq!(allowance.available(), initial);
            }
        }
    }
}

unsafe fn run_law2_zero_kernel_bytes(context: *mut hirsel_rt_kernel::Context, n: u64) {
    unsafe {
        let out = hirsel_core_host_listen(context, n, 0, 0, 0x7f000001, 0, 8, 1);
        assert_eq!(out.error, EXHAUSTED);
        let out2 = hirsel_core_host_connect(context, n, 0, 0, 0x7f000001, 80, 0, 0, 0, 1);
        assert_eq!(out2.error, EXHAUSTED);
    }
}

unsafe fn run_law2_inherited_listener(context: *mut hirsel_rt_kernel::Context, n: u64) {
    unsafe {
        // Adopt fd 3 with `notsent_lowat: 16384`; accepted child must inherit it.
        let mut opts = TcpOptions::defaults();
        opts.notsent_lowat = 16_384;
        let abi = TcpOptionsAbi::encode(&opts, 0);
        let l = hirsel_core_host_listen_with(context, n, 0, 0, 0x7f000001, 0, 8, &abi, 1);
        assert_eq!(l.error, IoError::OK);
        assert_eq!(
            l.port,
            std::env::var("HIRSEL_TEST_LISTEN_PORT")
                .unwrap()
                .parse::<u16>()
                .unwrap()
        );
        super::handover_tests::refused(&mut *context, l.value, true);
        let client = std::net::TcpStream::connect(("127.0.0.1", l.port)).unwrap();
        let accepted = hirsel_core_host_accept(context, l.value, 0, 0, 0, 1);
        assert_eq!(accepted.error, IoError::OK);
        let eff = read_effective(context, accepted.value);
        assert_eq!(eff.notsent_lowat, 16_384);
        assert!(eff.nodelay);
        hirsel_core_socket_drop(context, accepted.value);
        hirsel_core_socket_drop(context, l.value);
        drop(client);
    }
}
