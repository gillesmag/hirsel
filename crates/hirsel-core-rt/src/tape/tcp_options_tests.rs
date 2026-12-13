//! Fail-closed recording gates for TcpOptions surfaces while
//! default `connect_with`/`listen_with` record & replay cleanly on v34 tapes.
use super::*;
use crate::tape::tests::{Counted, REVISION, Store, expect, header};
use hirsel_core_net::tcp_options::{
    RECORDING_UNSUPPORTED, RxStampAbi, TcpEffectiveOptionsAbi, TcpOptions, TcpOptionsAbi,
    TxStampAbi,
};
use hirsel_rt_host::{
    host_file,
    net::{
        RulesStorage, SocketTape, TcpOrigin, TcpRoute, empty_buffer, hirsel_core_host_connect_with,
        hirsel_core_host_listen_with, hirsel_core_host_recv_stamped,
        hirsel_core_host_shared_send_stamped, hirsel_core_host_shared_take_stamped,
        hirsel_core_host_shared_tx_stamp, hirsel_core_host_tcp_quick_ack,
        hirsel_core_host_tcp_set_option, hirsel_core_net_tcp_options,
    },
};
use hirsel_rt_kernel::{
    context,
    provider::{IoError, Outcome, Request, Step},
};
use std::{
    ptr,
    sync::atomic::{AtomicUsize, Ordering},
};

const EXPECTED_REC_UNSUPPORTED: IoError = IoError {
    tag: 8,
    code: RECORDING_UNSUPPORTED,
};

static ISSUED_OPS: AtomicUsize = AtomicUsize::new(0);

unsafe extern "C" fn scripted_tcp_issue(_: *mut u8, request: *mut Request, _: u64) -> Step {
    let request = unsafe { &*request };
    match request.operation {
        LISTEN => {
            ISSUED_OPS.fetch_add(1, Ordering::Relaxed);
            Step {
                outcome: Outcome {
                    value: 40,
                    ..Outcome::default()
                },
                ..Step::default()
            }
        }
        CONNECT => {
            ISSUED_OPS.fetch_add(1, Ordering::Relaxed);
            Step {
                outcome: Outcome {
                    value: 44,
                    ..Outcome::default()
                },
                ..Step::default()
            }
        }
        op => {
            panic!("G-134 violation: non-default P3 op {op} reached host provider under recording")
        }
    }
}

#[test]
fn p3_s1_law6_g134_recording_defaults_pass_and_tuned_ops_fail_closed() {
    ISSUED_OPS.store(0, Ordering::Relaxed);
    let mut store = Store::default();
    let rules = RulesStorage::new([
        hirsel_core_net::GrantRule::parse("Connect 127.0.0.0/8 1-65535").unwrap(),
        hirsel_core_net::GrantRule::parse("Listen 127.0.0.0/8 0-65535").unwrap(),
    ]);
    let scripted = Provider {
        state: ptr::null_mut(),
        wait: hirsel_rt_host::provider::immediate::wait,
        issue: scripted_tcp_issue,
        resume: hirsel_rt_host::provider::immediate::resume,
        abort: hirsel_rt_host::provider::immediate::abort,
        deliver: hirsel_rt_host::provider::deliver,
    };

    // Phase 1: Record mode.
    {
        let host = Counted::new(Some(scripted));
        let h = header(REVISION);
        let (tape, _) = unsafe {
            Tape::open(
                REVISION,
                store.dir(),
                b"p3_g134",
                Mode::Record,
                &h,
                &expect(),
            )
        }
        .unwrap();
        let (provider, handle) = tape
            .on_tape(BareGrant::Net, (host.provider(), rules.handle()))
            .unwrap();
        let mut files = host_file::Files::default();
        let mut context = context::new(1 << 20);
        context.host_files = files.handle().into();
        files.net_tape = Some(SocketTape::new(provider, handle));
        let n = files.registry.grant(provider, handle);

        unsafe {
            // Default `listen_with` and `connect_with` delegate cleanly to existing LISTEN / CONNECT.
            let def_abi = TcpOptionsAbi::encode(&TcpOptions::defaults(), 0);
            let l = hirsel_core_host_listen_with(
                &mut context,
                n,
                0,
                0,
                0x7f000001,
                8080,
                8,
                &def_abi,
                1,
            );
            assert_eq!(l.error, IoError::OK);
            let c = hirsel_core_host_connect_with(
                &mut context,
                n,
                0,
                0,
                0x7f000001,
                8080,
                &def_abi,
                0,
                0,
                0,
                1,
            );
            assert_eq!(c.error, IoError::OK);
            let calls_after_defaults = host.calls.get();
            assert_eq!(ISSUED_OPS.load(Ordering::Relaxed), 2);
            assert!(calls_after_defaults >= 2);

            // Non-default `listen_with` and `connect_with` fail closed BEFORE host I/O.
            let mut tuned = TcpOptions::defaults();
            tuned.notsent_lowat = 16_384;
            let tuned_abi = TcpOptionsAbi::encode(&tuned, 0);
            let l_bad = hirsel_core_host_listen_with(
                &mut context,
                n,
                0,
                0,
                0x7f000001,
                8081,
                8,
                &tuned_abi,
                1,
            );
            assert_eq!(l_bad.error, EXPECTED_REC_UNSUPPORTED);
            let c_bad = hirsel_core_host_connect_with(
                &mut context,
                n,
                0,
                0,
                0x7f000001,
                8081,
                &tuned_abi,
                0,
                0,
                0,
                1,
            );
            assert_eq!(c_bad.error, EXPECTED_REC_UNSUPPORTED);

            // Live option ops fail closed under active recording.
            let socket = c.value;
            files.tcp_routes.insert(
                socket,
                TcpRoute {
                    provider,
                    origin: TcpOrigin::Connected(Default::default()),
                    ceiling: None,
                },
            );
            let set_res = hirsel_core_host_tcp_set_option(&mut context, socket, 0, 0, 0, 0, 1);
            let qa_res = hirsel_core_host_tcp_quick_ack(&mut context, socket | 1, 1);
            let mut eff_abi = TcpEffectiveOptionsAbi::default();
            let eff_res = hirsel_core_net_tcp_options(&mut context, socket, &mut eff_abi, 1);

            assert_eq!(set_res.error, EXPECTED_REC_UNSUPPORTED);
            assert_eq!(qa_res.error, EXPECTED_REC_UNSUPPORTED);
            assert_eq!(eff_res.error, EXPECTED_REC_UNSUPPORTED);

            // Timestamp ops fail closed under active recording before Group::reach or host I/O.
            let mut rx_buf = empty_buffer();
            let mut rx_stamp = RxStampAbi::default();
            let recv_st = hirsel_core_host_recv_stamped(
                &mut context,
                socket | 1,
                &mut rx_buf,
                64,
                0,
                0,
                0,
                &mut rx_stamp,
                1,
            );
            let take_st = hirsel_core_host_shared_take_stamped(
                &mut context,
                0,
                &mut rx_buf,
                &mut rx_stamp,
                1,
            );
            let prefix = empty_buffer();
            let tail = empty_buffer();
            let send_st =
                hirsel_core_host_shared_send_stamped(&mut context, 0, 1, &prefix, &tail, 1);
            let mut tx_stamp = TxStampAbi::default();
            let tx_st = hirsel_core_host_shared_tx_stamp(&mut context, 0, &mut tx_stamp, 1);

            assert_eq!(recv_st.error, EXPECTED_REC_UNSUPPORTED);
            assert_eq!(take_st.error, EXPECTED_REC_UNSUPPORTED);
            assert_eq!(send_st.error, EXPECTED_REC_UNSUPPORTED);
            assert_eq!(tx_st.error, EXPECTED_REC_UNSUPPORTED);

            // Zero host calls were made for any refused op.
            assert_eq!(ISSUED_OPS.load(Ordering::Relaxed), 2);
            assert_eq!(host.calls.get(), calls_after_defaults);
        }
        tape.end(&Ending::returned(&[])).unwrap();
    }

    // Phase 2: Replay mode verifies default `listen_with` and `connect_with` replay cleanly!
    {
        let host = Counted::new(None);
        let h = header(REVISION);
        let (tape, _) = unsafe {
            Tape::open(
                REVISION,
                store.dir(),
                b"p3_g134",
                Mode::Replay,
                &h,
                &expect(),
            )
        }
        .unwrap();
        let (provider, handle) = tape
            .on_tape(BareGrant::Net, (host.provider(), rules.handle()))
            .unwrap();
        tape.bind_replay_net_rules(handle, rules.handle());
        let mut files = host_file::Files::default();
        let mut context = context::new(1 << 20);
        context.host_files = files.handle().into();
        files.net_tape = Some(SocketTape::new(provider, handle));
        let n = files.registry.grant(provider, handle);

        unsafe {
            let def_abi = TcpOptionsAbi::encode(&TcpOptions::defaults(), 0);
            let l = hirsel_core_host_listen_with(
                &mut context,
                n,
                0,
                0,
                0x7f000001,
                8080,
                8,
                &def_abi,
                1,
            );
            assert_eq!(l.error, IoError::OK);
            let c = hirsel_core_host_connect_with(
                &mut context,
                n,
                0,
                0,
                0x7f000001,
                8080,
                &def_abi,
                0,
                0,
                0,
                1,
            );
            assert_eq!(c.error, IoError::OK);
            assert_eq!(host.calls.get(), 0);
        }
        tape.end(&Ending::returned(&[])).unwrap();
    }
}

#[test]
fn p3_s5_g134_udp_recording_defaults_pass_and_p3_options_fail_closed() {
    use hirsel_core_net::tcp_options::{
        TimestampConfig, TimestampDomain, TimestampMask, UdpOptionsAbi,
    };
    use hirsel_rt_host::udp_net::abi::{
        hirsel_core_host_udp_bind, hirsel_core_host_udp_bind_group, hirsel_core_host_udp_open,
    };
    use hirsel_rt_kernel::provider::Buffer;

    static UDP_ISSUED: AtomicUsize = AtomicUsize::new(0);
    unsafe extern "C" fn scripted_udp_issue(_: *mut u8, request: *mut Request, _: u64) -> Step {
        let request = unsafe { &*request };
        match request.operation {
            UDP_OPEN | UDP_BIND => {
                let n = UDP_ISSUED.fetch_add(1, Ordering::Relaxed) as u64;
                Step {
                    outcome: Outcome {
                        value: 100 + n,
                        ..Outcome::default()
                    },
                    ..Step::default()
                }
            }
            op => panic!("G-134 violation: unexpected UDP op {op} reached host provider"),
        }
    }

    UDP_ISSUED.store(0, Ordering::Relaxed);
    let mut store = Store::default();
    let rules = RulesStorage::new([
        hirsel_core_net::GrantRule::parse("UdpBind 127.0.0.0/8 0-65535").unwrap(),
        hirsel_core_net::GrantRule::parse("UdpSend 127.0.0.0/8 0-65535").unwrap(),
    ]);
    let scripted = Provider {
        state: ptr::null_mut(),
        wait: hirsel_rt_host::provider::immediate::wait,
        issue: scripted_udp_issue,
        resume: hirsel_rt_host::provider::immediate::resume,
        abort: hirsel_rt_host::provider::immediate::abort,
        deliver: hirsel_rt_host::provider::deliver,
    };

    let def_udp = UdpOptionsAbi::encode_raw(1, 1536, 0, 0, 0, None, 0);
    let busy_udp = UdpOptionsAbi::encode_raw(1, 1536, 0, 0, 25, None, 0);
    let stamped_udp = UdpOptionsAbi::encode_raw(
        1,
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
        7,
    );

    // Phase 1: Record mode.
    {
        let host = Counted::new(Some(scripted));
        let h = header(REVISION);
        let (tape, _) = unsafe {
            Tape::open(
                REVISION,
                store.dir(),
                b"p3_s5_udp_g134",
                Mode::Record,
                &h,
                &expect(),
            )
        }
        .unwrap();
        let (provider, handle) = tape
            .on_tape(BareGrant::Net, (host.provider(), rules.handle()))
            .unwrap();
        let mut files = host_file::Files::default();
        let mut context = context::new(1 << 20);
        context.host_files = files.handle().into();
        files.net_tape = Some(SocketTape::new(provider, handle));
        let n = files.registry.grant(provider, handle);

        unsafe {
            // Legacy default UDP (busy_poll_us == 0 && stamps == None) records unchanged.
            let opened = hirsel_core_host_udp_open(&mut context, n, false, &def_udp, 1);
            assert_eq!(opened.error, IoError::OK);
            let bound =
                hirsel_core_host_udp_bind(&mut context, n, 0, 0, 0x7f000001, 4433, &def_udp, 1);
            assert_eq!(bound.error, IoError::OK);
            let calls_after_defaults = host.calls.get();
            assert_eq!(UDP_ISSUED.load(Ordering::Relaxed), 2);

            // UDP options (busy_poll_us > 0 or stamps: Some(_)) fail closed before host I/O.
            assert_eq!(
                hirsel_core_host_udp_open(&mut context, n, false, &busy_udp, 1).error,
                EXPECTED_REC_UNSUPPORTED
            );
            assert_eq!(
                hirsel_core_host_udp_open(&mut context, n, false, &stamped_udp, 1).error,
                EXPECTED_REC_UNSUPPORTED
            );
            assert_eq!(
                hirsel_core_host_udp_bind(&mut context, n, 0, 0, 0x7f000001, 4434, &busy_udp, 1)
                    .error,
                EXPECTED_REC_UNSUPPORTED
            );
            assert_eq!(
                hirsel_core_host_udp_bind(&mut context, n, 0, 0, 0x7f000001, 4435, &stamped_udp, 1)
                    .error,
                EXPECTED_REC_UNSUPPORTED
            );
            let mut group_slots = [0u64; 2];
            let mut group_buf = Buffer {
                data: group_slots.as_mut_ptr().cast(),
                len: 0,
                capacity: 2,
            };
            assert_eq!(
                hirsel_core_host_udp_bind_group(
                    &mut context,
                    n,
                    0,
                    0,
                    0x7f000001,
                    4436,
                    &stamped_udp,
                    2,
                    0,
                    &mut group_buf,
                    1,
                )
                .error,
                EXPECTED_REC_UNSUPPORTED
            );

            // Zero host calls were made for any refused UDP op.
            assert_eq!(UDP_ISSUED.load(Ordering::Relaxed), 2);
            assert_eq!(host.calls.get(), calls_after_defaults);
        }
        tape.end(&Ending::returned(&[])).unwrap();
    }

    // Replay mode verifies default UDP replays cleanly while extended UDP options still fail closed.
    {
        let host = Counted::new(None);
        let h = header(REVISION);
        let (tape, _) = unsafe {
            Tape::open(
                REVISION,
                store.dir(),
                b"p3_s5_udp_g134",
                Mode::Replay,
                &h,
                &expect(),
            )
        }
        .unwrap();
        let (provider, handle) = tape
            .on_tape(BareGrant::Net, (host.provider(), rules.handle()))
            .unwrap();
        tape.bind_replay_net_rules(handle, rules.handle());
        let mut files = host_file::Files::default();
        let mut context = context::new(1 << 20);
        context.host_files = files.handle().into();
        files.net_tape = Some(SocketTape::new(provider, handle));
        let n = files.registry.grant(provider, handle);

        unsafe {
            assert_eq!(
                hirsel_core_host_udp_open(&mut context, n, false, &def_udp, 1).error,
                IoError::OK
            );
            assert_eq!(
                hirsel_core_host_udp_bind(&mut context, n, 0, 0, 0x7f000001, 4433, &def_udp, 1)
                    .error,
                IoError::OK
            );
            assert_eq!(
                hirsel_core_host_udp_open(&mut context, n, false, &busy_udp, 1).error,
                EXPECTED_REC_UNSUPPORTED
            );
            assert_eq!(
                hirsel_core_host_udp_bind(&mut context, n, 0, 0, 0x7f000001, 4434, &stamped_udp, 1)
                    .error,
                EXPECTED_REC_UNSUPPORTED
            );
            assert_eq!(host.calls.get(), 0);
        }
        tape.end(&Ending::returned(&[])).unwrap();
    }
}
