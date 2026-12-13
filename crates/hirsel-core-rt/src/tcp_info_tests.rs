//! `NET-1` runtime tests for portable `net.info`, `net.read_info`,
//! `net.write_info`, and `host.shared_info`.
use hirsel_core_net::{
    Rule, RuleView, TlsRule,
    tcp_options::{OPTION_UNSUPPORTED, TcpInfoAbi, TcpState},
};
use hirsel_rt_host::{entry::*, host_file::Files, net::*, tls::hirsel_core_tls_connect_v1};
use hirsel_rt_kernel::{
    Context, causes,
    channel::*,
    context,
    process::View,
    provider::*,
    tasks::{
        SchedulerProvider,
        layout::{Body, ValueLayout},
        run_root_with_unit_contained,
    },
};
use rustls::{
    ServerConfig, ServerConnection, StreamOwned,
    pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject},
};
use std::{
    io::{Read, Write},
    net::{TcpListener, TcpStream},
    os::{
        fd::{FromRawFd, OwnedFd},
        unix::net::UnixStream,
    },
    ptr,
    sync::Arc,
    thread,
};

const CA: &[u8] = include_bytes!("../testdata/tls/ca.pem");
const ALPHA: &[u8] = include_bytes!("../testdata/tls/alpha.pem");
const ALPHA_KEY: &[u8] = include_bytes!("../testdata/tls/alpha.key.pem");
const CA_PIN: &str = "d4c560070b962c766dec951c8ce6a9fba6869ad862f84e349cd97626d5c83cc7";

fn scalar_u64_layout() -> ValueLayout {
    ValueLayout {
        bytes: 8,
        align: 8,
        logical: 8,
        clean: None,
    }
}

fn buf_of(bytes: &[u8]) -> Buffer {
    Buffer {
        data: bytes.as_ptr().cast_mut(),
        len: bytes.len(),
        capacity: 0,
    }
}

fn view(bytes: &[u8]) -> View {
    View {
        data: bytes.as_ptr(),
        len: bytes.len(),
    }
}

fn run_in_task(
    root: Body,
    mut files: Files,
    #[cfg(feature = "record")] group: Option<hirsel_rt_kernel::recording::group::Group>,
) {
    let rules = [RuleView::address(
        Rule::parse("Connect 127.0.0.0/8 1-65535").unwrap(),
    )];
    let config = OsConfig {
        root_limit: 1 << 20,
        grant_mask: GrantKind::Net.bit() | GrantKind::Clock.bit(),
        stdout_fd: 1,
        stderr_fd: 2,
        net_rules: rules.as_ptr(),
        net_rules_len: rules.len(),
        target: view(b"tcp-info-task"),
        ..OsConfig::default()
    };
    let mut context = context::new(1 << 20);
    context.host_files = files.handle().into();
    causes::task_start(&mut context).unwrap();
    // SAFETY: `owner`, `context`, and `files` remain pinned for the entire root run.
    unsafe {
        let owner = hirsel_core_os_process_new(&config);
        assert!(!owner.process.is_null());
        context.run = hirsel_core_os_process_config(owner.process);
        #[cfg(feature = "record")]
        let g = group;
        #[cfg(not(feature = "record"))]
        let g = None;
        run_root_with_unit_contained(
            &mut context,
            root,
            ptr::null_mut(),
            ptr::null_mut(),
            0,
            0,
            SchedulerProvider::default(),
            None,
            g,
            None,
        )
        .unwrap();
        files.close_all(&mut context);
        context.run = ptr::null();
        hirsel_core_os_process_free(owner.process);
    }
}

unsafe extern "C" fn loopback_info_root(context: *mut Context, _: *mut u8, _: *mut u8) -> u8 {
    // SAFETY: running inside a live task with pinned `Files`.
    unsafe {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let client = TcpStream::connect(addr).unwrap();
        client.set_nonblocking(true).unwrap();
        let (mut server, _) = listener.accept().unwrap();

        let files = &mut *hirsel_rt_host::host_file::files(context);
        let sock = files.sockets.insert(OwnedFd::from(client)).unwrap();

        // 1. Whole socket: net.info(s)
        let mut abi = TcpInfoAbi::default();
        let out = hirsel_core_net_info(context, sock, &mut abi, 1);
        assert_eq!(out.error, IoError::OK);
        let before = abi.decode().expect("valid TcpInfo");
        assert_eq!(before.state, TcpState::Established);
        assert!(before.snd_mss > 0);
        assert!(before.snd_cwnd_bytes >= before.snd_mss);

        // 2. Split halves: net.read_info(r) and net.write_info(w)
        let split = hirsel_core_net_split(context, sock, 2);
        assert_eq!(split.error, IoError::OK);
        let (read_half, write_half) = (split.value, split.written);

        let mut r_abi = TcpInfoAbi::default();
        assert_eq!(
            hirsel_core_net_read_info(context, read_half, &mut r_abi, 3).error,
            IoError::OK
        );
        let r_info = r_abi.decode().unwrap();
        assert_eq!(r_info.state, TcpState::Established);
        assert!(r_info.snd_mss > 0);
        assert!(r_info.snd_cwnd_bytes >= r_info.snd_mss);

        let mut w_abi = TcpInfoAbi::default();
        assert_eq!(
            hirsel_core_net_write_info(context, write_half, &mut w_abi, 4).error,
            IoError::OK
        );
        let w_info = w_abi.decode().unwrap();
        assert_eq!(w_info.state, TcpState::Established);
        assert!(w_info.snd_cwnd_bytes >= w_info.snd_mss);

        // 3. Exchange bytes and check monotonic counters.
        let payload = vec![0x42u8; 4096];
        let mut recv_buf = vec![0u8; 4096];
        let mut sent_total = 0usize;
        while sent_total < payload.len() {
            let p = buf_of(&payload[sent_total..]);
            let empty = buf_of(&[]);
            let res = hirsel_core_host_send_pair(context, write_half, &p, &empty, 0, 0, 0, 5);
            assert_eq!(res.error, IoError::OK);
            sent_total += res.value as usize;
        }
        server.read_exact(&mut recv_buf).unwrap();
        server.write_all(&payload).unwrap();
        let mut got = vec![0u8; 4096];
        let mut carrier = Buffer {
            data: got.as_mut_ptr(),
            len: 0,
            capacity: got.len(),
        };
        while carrier.len < 4096 {
            let res = hirsel_core_host_recv_bounded(
                context,
                read_half,
                &mut carrier,
                (4096 - carrier.len) as u64,
                0,
                0,
                0,
                6,
            );
            assert_eq!(res.error, IoError::OK);
        }

        let mut after_abi = TcpInfoAbi::default();
        assert_eq!(
            hirsel_core_net_read_info(context, read_half, &mut after_abi, 7).error,
            IoError::OK
        );
        let after = after_abi.decode().unwrap();
        assert!(after.bytes_sent.unwrap() >= before.bytes_sent.unwrap() + 4096);
        assert!(after.bytes_received.unwrap() >= before.bytes_received.unwrap() + 4096);
        if let (Some(acked_before), Some(acked_after)) = (before.bytes_acked, after.bytes_acked) {
            assert!(acked_after >= acked_before + 4096);
        }

        // 4. SharedReceive: read member (key 10), lent writer (key 20), missing key -> ENOENT,
        //    and Unix stream member (key 30) -> OPTION_UNSUPPORTED.
        let chan = hirsel_core_channel_new(context, 4, scalar_u64_layout(), 8);
        let sr = hirsel_core_host_shared_receive(context, chan.sender, 7, 9);
        assert_eq!(sr.error, IoError::OK);
        let sr = sr.value;
        assert_eq!(
            hirsel_core_host_shared_add(context, sr, read_half, 10, 10).error,
            IoError::OK
        );
        assert_eq!(
            hirsel_core_host_shared_add_writer(context, sr, write_half, 20, 11).error,
            IoError::OK
        );

        let mut s_read_abi = TcpInfoAbi::default();
        assert_eq!(
            hirsel_core_host_shared_info(context, sr, 10, &mut s_read_abi, 12).error,
            IoError::OK
        );
        let s_read = s_read_abi.decode().unwrap();
        assert_eq!(s_read.state, TcpState::Established);
        assert!(s_read.snd_cwnd_bytes >= s_read.snd_mss);
        assert!(s_read.bytes_sent.unwrap() >= after.bytes_sent.unwrap());

        let mut s_write_abi = TcpInfoAbi::default();
        assert_eq!(
            hirsel_core_host_shared_info(context, sr, 20, &mut s_write_abi, 13).error,
            IoError::OK
        );
        let s_write = s_write_abi.decode().unwrap();
        assert_eq!(s_write.state, TcpState::Established);
        assert!(s_write.snd_cwnd_bytes >= s_write.snd_mss);

        // Missing key returns Other(ENOENT).
        let mut missing_abi = TcpInfoAbi::default();
        let missing = hirsel_core_host_shared_info(context, sr, 999, &mut missing_abi, 14);
        assert_eq!(
            missing.error,
            IoError {
                tag: 8,
                code: libc::ENOENT as u32,
            }
        );

        // Unix stream member inside SharedReceive returns Other(OPTION_UNSUPPORTED).
        let (u1, _u2) = UnixStream::pair().unwrap();
        u1.set_nonblocking(true).unwrap();
        let ukey = files.sockets.insert(OwnedFd::from(u1)).unwrap();
        let usplit = hirsel_core_net_split(context, ukey, 15);
        assert_eq!(usplit.error, IoError::OK);
        assert_eq!(
            hirsel_core_host_shared_add(context, sr, usplit.value, 30, 16).error,
            IoError::OK
        );
        let mut u_abi = TcpInfoAbi::default();
        assert_eq!(
            hirsel_core_host_shared_info(context, sr, 30, &mut u_abi, 17).error,
            IoError {
                tag: 8,
                code: OPTION_UNSUPPORTED,
            }
        );
        assert_eq!(
            hirsel_core_net_write_info(context, usplit.written, &mut u_abi, 18).error,
            IoError {
                tag: 8,
                code: OPTION_UNSUPPORTED,
            }
        );
        hirsel_core_socket_drop(context, usplit.written);

        // Whole Unix stream socket returns Other(OPTION_UNSUPPORTED).
        let (u3, _u4) = UnixStream::pair().unwrap();
        let uwhole = files.sockets.insert(OwnedFd::from(u3)).unwrap();
        assert_eq!(
            hirsel_core_net_info(context, uwhole, &mut u_abi, 19).error,
            IoError {
                tag: 8,
                code: OPTION_UNSUPPORTED,
            }
        );
        hirsel_core_socket_drop(context, uwhole);

        // Exec pipe fds return Other(OPTION_UNSUPPORTED).
        let mut pfds = [0; 2];
        assert_eq!(libc::pipe(pfds.as_mut_ptr()), 0);
        let pr = files
            .sockets
            .insert_pipe(OwnedFd::from_raw_fd(pfds[0]), false)
            .unwrap();
        let pw = files
            .sockets
            .insert_pipe(OwnedFd::from_raw_fd(pfds[1]), true)
            .unwrap();
        assert_eq!(
            hirsel_core_net_read_info(context, pr, &mut u_abi, 20).error,
            IoError {
                tag: 8,
                code: OPTION_UNSUPPORTED,
            }
        );
        assert_eq!(
            hirsel_core_net_write_info(context, pw, &mut u_abi, 21).error,
            IoError {
                tag: 8,
                code: OPTION_UNSUPPORTED,
            }
        );
        hirsel_core_socket_drop(context, pr);
        hirsel_core_socket_drop(context, pw);

        hirsel_core_socket_drop(context, sr);
        hirsel_core_sender_drop(chan.sender);
        hirsel_core_receiver_drop(context, chan.receiver);
        0
    }
}

#[test]
fn law5_loopback_tcp_info_shared_unix_and_pipe() {
    run_in_task(
        loopback_info_root,
        Files::default(),
        #[cfg(feature = "record")]
        None,
    );
}

#[test]
fn law5_tls_halves_query_underlying_tcp_without_disturbing_session() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    thread::scope(|scope| {
        scope.spawn(move || {
            let certs: Vec<_> = CertificateDer::pem_slice_iter(ALPHA)
                .map(Result::unwrap)
                .collect();
            let key = PrivateKeyDer::from_pem_slice(ALPHA_KEY).unwrap();
            let cfg = Arc::new(
                ServerConfig::builder_with_provider(Arc::new(
                    rustls::crypto::ring::default_provider(),
                ))
                .with_safe_default_protocol_versions()
                .unwrap()
                .with_no_client_auth()
                .with_single_cert(certs, key)
                .unwrap(),
            );
            let (stream, _) = listener.accept().unwrap();
            let conn = ServerConnection::new(cfg).unwrap();
            let mut tls = StreamOwned::new(conn, stream);
            let mut req = [0u8; 5];
            tls.read_exact(&mut req).unwrap();
            assert_eq!(&req, b"ping!");
            tls.write_all(b"pong!").unwrap();
            tls.flush().unwrap();
            let mut req2 = [0u8; 5];
            tls.read_exact(&mut req2).unwrap();
            assert_eq!(&req2, b"done!");
        });

        let tls_rule =
            TlsRule::parse(&format!("Tls alpha.test 0-65535 Roots=sha256:{CA_PIN}")).unwrap();
        let patterns = tls_rule.pattern_text();
        let rules = [
            RuleView::address(Rule::parse("Connect 127.0.0.0/8 1-65535").unwrap()),
            RuleView::tls(&tls_rule, &patterns),
        ];
        let config = OsConfig {
            root_limit: 1 << 20,
            grant_mask: GrantKind::Net.bit() | GrantKind::Clock.bit() | GrantKind::Random.bit(),
            stdout_fd: 1,
            stderr_fd: 2,
            net_rules: rules.as_ptr(),
            net_rules_len: rules.len(),
            target: view(b"tls-info-law"),
            ..OsConfig::default()
        };

        // SAFETY: fixture pins config, context, and files through completion.
        unsafe {
            let owner = hirsel_core_os_process_new(&config);
            assert!(!owner.process.is_null());
            let run = hirsel_core_os_process_config(owner.process);
            let mut files = Files::default();
            files.sockets.poller().unwrap();
            let mut context = context::new(1 << 20);
            context.host_files = files.handle().into();
            context.run = run;
            let net = hirsel_core_entry_grant(run, GrantKind::Net as u8, 0);

            let conn =
                hirsel_core_host_connect(&mut context, net, 0, 0, 0x7f000001, port, 0, 0, 0, 1);
            assert_eq!(conn.error, IoError::OK);

            let name = buf_of(b"alpha.test");
            let roots = buf_of(CA);
            let alpn_list = Buffer {
                data: ptr::null_mut(),
                len: 0,
                capacity: 0,
            };
            let mut receipt = 0u64;
            let upgraded = hirsel_core_tls_connect_v1(
                &mut context,
                net,
                conn.value,
                &name,
                1,
                &roots,
                &alpn_list,
                0,
                0,
                0,
                0,
                &mut receipt,
                2,
            );
            assert_eq!(upgraded.outcome.error, IoError::OK);
            let read_half = upgraded.outcome.value | 1;
            let write_half = upgraded.outcome.value | 2;

            // Query info on both TLS halves immediately after handshake.
            let mut r_abi = TcpInfoAbi::default();
            let mut w_abi = TcpInfoAbi::default();
            assert_eq!(
                hirsel_core_net_read_info(&mut context, read_half, &mut r_abi, 3).error,
                IoError::OK
            );
            assert_eq!(
                hirsel_core_net_write_info(&mut context, write_half, &mut w_abi, 4).error,
                IoError::OK
            );
            let before = r_abi.decode().unwrap();
            assert_eq!(before.state, TcpState::Established);
            assert!(before.snd_mss > 0);
            assert!(before.snd_cwnd_bytes >= before.snd_mss);
            assert_eq!(w_abi.decode().unwrap().state, TcpState::Established);

            // Verify TLS plaintext still flows cleanly before and after info queries.
            let ping = buf_of(b"ping!");
            let empty = buf_of(&[]);
            let sent =
                hirsel_core_host_send_pair(&mut context, write_half, &ping, &empty, 0, 0, 0, 5);
            assert_eq!((sent.error, sent.value), (IoError::OK, 5));

            let mut reply = [0u8; 5];
            let mut rbuf = Buffer {
                data: reply.as_mut_ptr(),
                len: 0,
                capacity: reply.len(),
            };
            while rbuf.len < 5 {
                let got = hirsel_core_host_recv_bounded(
                    &mut context,
                    read_half,
                    &mut rbuf,
                    (5 - rbuf.len) as u64,
                    0,
                    0,
                    0,
                    6,
                );
                assert_eq!(got.error, IoError::OK);
            }
            assert_eq!(&reply, b"pong!");

            let mut after_abi = TcpInfoAbi::default();
            assert_eq!(
                hirsel_core_net_write_info(&mut context, write_half, &mut after_abi, 7).error,
                IoError::OK
            );
            let after = after_abi.decode().unwrap();
            assert_eq!(after.state, TcpState::Established);
            assert!(after.bytes_sent.unwrap() > before.bytes_sent.unwrap());
            assert!(after.bytes_received.unwrap() > before.bytes_received.unwrap());

            let done = buf_of(b"done!");
            let sent2 =
                hirsel_core_host_send_pair(&mut context, write_half, &done, &empty, 0, 0, 0, 8);
            assert_eq!((sent2.error, sent2.value), (IoError::OK, 5));

            hirsel_core_socket_drop(&mut context, write_half);
            hirsel_core_socket_drop(&mut context, read_half);
            files.close_all(&mut context);
            context.run = ptr::null();
            hirsel_core_os_process_free(owner.process);
        }
    });
}
