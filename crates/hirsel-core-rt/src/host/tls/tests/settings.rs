use super::*;
use hirsel_rt_host::net::{DENIED, tls_failure};
use hirsel_rt_kernel::Joined;
use hirsel_rt_kernel::provider::IoError;
use hirsel_rt_kernel::provider::Outcome;
use hirsel_rt_kernel::tasks::continuations::task_waits_for_provider;
use std::ptr;

fn malformed_case(case: usize) {
    let detail = [1, 1, 2, 3, 3][case];
    let mut run = Run::new();
    let listener = listener();
    let port = listener.local_addr().unwrap().port();
    let key = run.connect(port);
    let mut peer = crate::loopback::accept_local(&listener).unwrap();
    assert_error(
        run.upgrade(key, b"alpha.test", Some(CA), &[b"x"]).outcome,
        tls_failure(9, detail),
    );
    assert_eq!(peer.read(&mut [0]).unwrap(), 0);
}

#[test]
fn configured_settings_refuse_first_tls_open() {
    const CASE: &str = "HIRSEL_TLS_SETTING_CASE";
    if let Some(case) = std::env::var_os(CASE) {
        malformed_case(case.to_str().unwrap().parse().unwrap());
        return;
    }
    for (case, name, value) in [
        (0, "alpn_count", 0),
        (1, "alpn_count", 65),
        (2, "ticket_cache", 67_108_865),
        (3, "committed_ciphertext", 36_873),
        (4, "committed_ciphertext", 262_561),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("network.hcfg");
        std::fs::write(
            &path,
            format!("host_v1.Network(tls: Some(TlsSettings({name}: Some({value}))))"),
        )
        .unwrap();
        let out = hirsel_test_platform::process::command()
            .args([
                "--exact",
                "host::tls::tests::settings::configured_settings_refuse_first_tls_open",
                "--nocapture",
            ])
            .env(CASE, case.to_string())
            .env("HIRSEL_NETWORK_SETTINGS", &path)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "case {case}: {}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
    }
}

pub(super) fn configured_alpn() {
    for count in [2, 64] {
        let mut run = Run::with_files(host_file::Files::with_tls(hirsel_core_net::tls::Settings {
            alpn_count: count,
            ..Default::default()
        }));
        let names: Vec<_> = (0..count)
            .map(|index| {
                let mut name = [b'y'; 255];
                name[254] = b'!' + index as u8;
                name
            })
            .collect();
        let offers: Vec<_> = names.iter().map(|name| name.as_slice()).collect();
        let choice = *offers.last().unwrap();
        let (port, peer) = serve(listener(), certificate_config(&[choice]), |mut server| {
            server_handshake(&mut server).unwrap();
        });
        let key = run.connect(port);
        let result = run.upgrade(key, b"alpha.test", Some(CA), &offers);
        assert_eq!(
            (result.outcome.error, result.outcome.written),
            (IoError::OK, count as u64)
        );
        run.release_halves(result.outcome.value);
        peer.joined();
    }

    let mut run = Run::with_files(host_file::Files::with_tls(hirsel_core_net::tls::Settings {
        alpn_count: 2,
        ..Default::default()
    }));
    let listener = listener();
    let port = listener.local_addr().unwrap().port();
    for offered in [
        &[b"x".as_slice(), b"y", b"z"][..],
        &[b"".as_slice()][..],
        &[&[b'x'; 256][..]][..],
        &[b"x".as_slice(), b"x"][..],
    ] {
        let key = run.connect(port);
        let mut peer = crate::loopback::accept_local(&listener).unwrap();
        assert_error(
            run.upgrade(key, b"alpha.test", Some(CA), offered).outcome,
            tls_failure(2, 0),
        );
        assert_eq!(peer.read(&mut [0]).unwrap(), 0);
    }
}

pub(super) fn cache_budget() {
    for (bytes, second, refused) in [
        (1536 * 1024, HandshakeKind::Resumed, 2),
        (8 * 1024, HandshakeKind::Full, 3),
    ] {
        let mut run = Run::with_files(host_file::Files::with_tls(hirsel_core_net::tls::Settings {
            ticket_cache: bytes,
            ..Default::default()
        }));
        resumption(&mut run, second);
        let cache =
            hirsel_rt_host::os_tls::Cache::existing(run.files.registry.run_grants()).unwrap();
        assert_eq!(cache.refusals(), refused);
    }
}

const PAUSED_SOCKET_BUFFER: i32 = 4096;
const DRAIN_SOCKET_BUFFER: i32 = 128 * 1024;

fn set_socket_option(fd: i32, level: i32, option: i32, value: i32) {
    let result = unsafe {
        libc::setsockopt(
            fd,
            level,
            option,
            (&raw const value).cast(),
            size_of::<i32>() as libc::socklen_t,
        )
    };
    assert_eq!(result, 0, "{}", std::io::Error::last_os_error());
}

fn resume_peer(fd: i32, resume: &mpsc::Sender<()>) {
    // The client has observed backpressure. Let the peer drain with room for
    // several records in the send buffer.
    set_socket_option(fd, libc::SOL_SOCKET, libc::SO_SNDBUF, DRAIN_SOCKET_BUFFER);
    resume.send(()).unwrap();
}

pub(super) fn committed_prefix(run: &mut Run) {
    const LEN: usize = 1 << 20;
    let mut config = certificate_config(&[]);
    // The client only writes. Unread tickets can turn its final close into a TCP reset.
    config.send_tls13_tickets = 0;
    let (read, start) = mpsc::channel();
    let (port, peer) = serve(listener(), config, move |mut server| {
        server_handshake(&mut server).unwrap();
        start.recv().unwrap();
        let mut all = Vec::with_capacity(LEN);
        if let Err(error) = server.read_to_end(&mut all) {
            assert_eq!(error.kind(), std::io::ErrorKind::UnexpectedEof, "{error}");
        }
        all
    });
    let key = run.connect(port);
    let fd = run.files.sockets.fd(key);
    set_socket_option(fd, libc::SOL_SOCKET, libc::SO_SNDBUF, PAUSED_SOCKET_BUFFER);
    let result = run.upgrade(key, b"alpha.test", Some(CA), &[]);
    assert_eq!(result.outcome.error, IoError::OK);
    let pattern: Vec<_> = (0..LEN).map(|i| (i % 251) as u8).collect();
    let mut start = Some(read);
    let mut offset = 0;
    while offset < LEN {
        let at = if start.is_some() {
            run.now()
        } else {
            run.now() + 2_000_000
        };
        let rest = &pattern[offset..];
        let (prefix, tail) = rest.split_at(rest.len().min(8192));
        let out = unsafe {
            hirsel_core_host_send_pair(
                &raw mut *run.context,
                key | 2,
                &input(prefix),
                &input(tail),
                1,
                run.clock,
                at,
                4,
            )
        };
        if out.error.tag == 6 {
            assert_eq!(out.value, 0);
            assert!(offset > 0 && offset < LEN);
            if let Some(start) = start.take() {
                resume_peer(fd, &start);
            }
        } else {
            assert_eq!(out.error, IoError::OK);
            assert!(out.value > 0);
            offset += out.value as usize;
        }
    }
    assert!(start.is_none(), "peer paused until a send deadline passed");
    // An empty send flushes the final committed record before one-shot drop.
    let out = unsafe {
        hirsel_core_host_send_pair(
            &raw mut *run.context,
            key | 2,
            &input(&[]),
            &input(&[]),
            0,
            0,
            0,
            4,
        )
    };
    assert_eq!(out.error, IoError::OK);
    run.release_halves(key);
    assert_eq!(peer.joined(), pattern);
}

struct SlotSend<'a> {
    key: u64,
    fd: i32,
    bytes: &'a [u8],
    resume_peer: mpsc::Sender<()>,
    cancel: bool,
    first_slot: usize,
    sent: Outcome,
}

unsafe extern "C" fn send_slot(context: *mut Context, _: *mut u8, input: *mut u8) -> u8 {
    unsafe {
        let case = input.cast::<*mut SlotSend<'_>>().read();
        (*case).sent = hirsel_core_host_send_pair(
            context,
            (*case).key | 2,
            &self::input((*case).bytes),
            &self::input(b""),
            0,
            0,
            0,
            3,
        );
    }
    0
}

unsafe extern "C" fn drain_slot(context: *mut Context, _: *mut u8, input: *mut u8) -> u8 {
    unsafe {
        let mut case = input.cast::<*mut SlotSend<'_>>().read();
        let child = hirsel_core_spawn(
            context,
            0,
            8192,
            (&raw mut case).cast(),
            send_slot,
            crate::tasks_tests::layout::<*mut SlotSend<'_>, ()>(0),
            5,
        );
        assert!(!child.task.is_null());
        checkpoint();
        let waiting = task_waits_for_provider(child.task);
        if (&*case).bytes.len() == (*case).first_slot {
            assert!(waiting);
        }
        if (*case).cancel {
            if waiting {
                hirsel_core_cancel(context, child.task);
            }
        } else {
            resume_peer((*case).fd, &(*case).resume_peer);
        }
        let joined = hirsel_core_join(context, child.task, std::ptr::null_mut(), 5);
        assert_eq!((joined.kind, joined.status), (0, 0));
        if (*case).cancel {
            resume_peer((*case).fd, &(*case).resume_peer);
            // Cancellation returns the committed count, so the next send
            // resumes the queued ciphertext without replaying the plaintext.
            assert_eq!(
                ((*case).sent.error, (*case).sent.value),
                (IoError::OK, (*case).first_slot as u64)
            );
            let sent = &*case;
            let remaining = &sent.bytes[sent.first_slot..];
            let flushed = hirsel_core_host_send_pair(
                context,
                (*case).key | 2,
                &self::input(remaining),
                &self::input(b""),
                0,
                0,
                0,
                6,
            );
            assert_eq!(
                (flushed.error, flushed.value),
                (IoError::OK, remaining.len() as u64)
            );
        }
    }
    0
}

pub(super) fn committed_final_slot(run: &mut Run, first_slot: usize) {
    for (cancel, slots) in [(false, 1), (true, 1), (true, 2)] {
        let size = first_slot * slots;
        let listener = listener();
        set_socket_option(
            listener.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_RCVBUF,
            PAUSED_SOCKET_BUFFER,
        );
        let (resume_peer, paused) = mpsc::channel();
        let (port, peer) = serve(listener, certificate_config(&[]), move |mut server| {
            server_handshake(&mut server).unwrap();
            paused.recv().unwrap();
            let fd = server.sock.as_raw_fd();
            set_socket_option(fd, libc::SOL_SOCKET, libc::SO_RCVBUF, DRAIN_SOCKET_BUFFER);
            // Linux retains the receive-window clamp set at connection setup.
            // Enlarge it now so a full TLS record fits in the receive window.
            #[cfg(target_os = "linux")]
            set_socket_option(
                fd,
                libc::IPPROTO_TCP,
                libc::TCP_WINDOW_CLAMP,
                i32::from(u16::MAX),
            );
            let mut bytes = vec![0; size];
            server.read_exact(&mut bytes).unwrap();
            assert!(bytes.iter().enumerate().all(|(i, &b)| b == (i % 251) as u8));
            server.write_all(b"!").unwrap();
            server.conn.send_close_notify();
            server.flush().unwrap();
        });
        let key = run.connect(port);
        let fd = run.files.sockets.fd(key);
        set_socket_option(fd, libc::SOL_SOCKET, libc::SO_SNDBUF, PAUSED_SOCKET_BUFFER);
        assert_eq!(
            run.upgrade(key, b"alpha.test", Some(CA), &[]).outcome.error,
            IoError::OK
        );
        let bytes: Vec<_> = (0..size).map(|i| (i % 251) as u8).collect();
        let mut case = SlotSend {
            key,
            fd,
            bytes: &bytes,
            resume_peer,
            cancel,
            first_slot,
            sent: Outcome::default(),
        };
        let mut input = &raw mut case;
        unsafe {
            hirsel_rt_kernel::causes::task_start(&mut run.context).unwrap();
            let status = run_root(
                &raw mut *run.context,
                drain_slot,
                (&raw mut input).cast(),
                std::ptr::null_mut(),
                size_of::<*mut SlotSend<'_>>(),
                0,
                Default::default(),
            );
            assert_eq!(status, 0);
        }
        assert_eq!(
            (case.sent.error, case.sent.value),
            (IoError::OK, first_slot as u64)
        );
        let mut reply = [0];
        let (out, n) = read_tls_law(run, key, &mut reply);
        assert_eq!((out.error, n, reply), (IoError::OK, 1, [b'!']));
        run.release_halves(key);
        peer.joined();
    }
}

pub(super) fn resumption(run: &mut Run, second: HandshakeKind) {
    const PROTOCOL: &[u8] = b"http/1.1";
    let listener = listener();
    let port = listener.local_addr().unwrap().port();
    let config = Arc::new(certificate_config(&[PROTOCOL]));
    let peer = thread::spawn(move || {
        let kinds = std::array::from_fn::<_, 2, _>(|_| {
            let socket = crate::loopback::accept_local(&listener).unwrap();
            let mut server =
                StreamOwned::new(ServerConnection::new(config.clone()).unwrap(), socket);
            server_handshake(&mut server).unwrap();
            server.write_all(b"!").unwrap();
            server.conn.handshake_kind().unwrap()
        });
        let wrong = certificate_for(
            include_bytes!("../../../../testdata/tls/beta.pem"),
            include_bytes!("../../../../testdata/tls/beta.key.pem"),
            &[PROTOCOL],
        );
        // A replacement server has no corresponding session and must present its leaf.
        let socket = crate::loopback::accept_local(&listener).unwrap();
        let mut server = StreamOwned::new(ServerConnection::new(Arc::new(wrong)).unwrap(), socket);
        assert!(server_handshake(&mut server).is_err());
        kinds
    });
    let digest = ALPHA_DIGEST.trim();
    let expected =
        std::array::from_fn(|i| u64::from_str_radix(&digest[i * 16..][..16], 16).unwrap());
    for expected_kind in [HandshakeKind::Full, second] {
        let key = run.connect(port);
        let result = run.upgrade(key, b"alpha.test", Some(CA), &[PROTOCOL]);
        assert_eq!(
            (result.outcome.error, result.outcome.written),
            (IoError::OK, 1)
        );
        assert_eq!(result.peer, expected);
        let receipt = run.files.tls_peer_evidence(result.outcome.value).unwrap();
        assert_eq!(receipt.version, rustls::ProtocolVersion::TLSv1_3);
        assert_eq!(receipt.group, Some(rustls::NamedGroup::X25519));
        assert_eq!(receipt.name.as_deref(), Some("alpha.test"));
        assert_eq!(receipt.alpn.as_deref(), Some(PROTOCOL));
        assert_eq!(receipt.resumed, expected_kind == HandshakeKind::Resumed);
        // The first application read also processes any pending TLS 1.3 tickets.
        let mut byte = 0;
        let mut buffer = Buffer {
            data: &mut byte,
            len: 0,
            capacity: 1,
        };
        let out = unsafe {
            hirsel_core_host_recv_bounded(
                &raw mut *run.context,
                key | 1,
                &mut buffer,
                1,
                0,
                0,
                0,
                3,
            )
        };
        assert_eq!((out.error, out.value, byte), (IoError::OK, 1, b'!'));
        run.release_halves(key);
    }
    let key = run.connect(port);
    let result = run.upgrade(key, b"alpha.test", Some(CA), &[PROTOCOL]);
    assert_error(result.outcome, tls_failure(0, 1));
    assert_eq!(peer.joined(), [HandshakeKind::Full, second]);
}
