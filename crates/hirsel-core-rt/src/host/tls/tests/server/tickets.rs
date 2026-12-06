use super::*;
use hirsel_core_ids::launch::GrantKind;
use hirsel_rt_kernel::Joined;

pub(super) fn fleet_resumption(run: &mut Run, server: &Server) {
    use hirsel_rt_host::os_tls::TEST_TICKET_TIME_MS;
    use hirsel_rt_host::{
        secret::ticket::hirsel_core_secret_ticket_key,
        tls_server::hirsel_core_tls_accept_with_tickets,
    };
    use std::sync::atomic::Ordering::Relaxed;
    const ISSUED: u64 = 1_000_000_000;

    let random = unsafe { hirsel_core_entry_grant(run.context.run, GrantKind::Random as u8, 0) };
    let ticket = unsafe { hirsel_core_secret_ticket_key(&raw mut *run.context, random, 1) };
    assert_eq!(ticket.error, IoError::OK);
    let identity = run.serving_key("alpha", b"tls_serve");
    let mut roots = RootCertStore::empty();
    roots
        .add(CertificateDer::from_pem_slice(&fixture("ca.pem")).unwrap())
        .unwrap();
    let mut config =
        ClientConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
            .with_protocol_versions(&[&rustls::version::TLS13])
            .unwrap()
            .with_root_certificates(roots)
            .with_no_client_auth();
    config.enable_early_data = true;
    let config = Arc::new(config);
    let connect = |run: &mut Run, now: u64| {
        TEST_TICKET_TIME_MS.store(now, Relaxed);
        let config = config.clone();
        let socket = TcpStream::connect((Ipv4Addr::LOCALHOST, server.port)).unwrap();
        let port = socket.local_addr().unwrap().port();
        let client = thread::spawn(move || {
            let name = ServerName::try_from("alpha.test").unwrap();
            let mut connection = ClientConnection::new(config, name).unwrap();
            assert!(connection.early_data().is_none());
            let mut stream = StreamOwned::new(connection, socket);
            let mut bytes = [0; 8];
            stream.read_exact(&mut bytes).unwrap();
            assert_eq!(&bytes, b"accepted");
            (
                stream.conn.handshake_kind().unwrap(),
                stream.conn.tls13_tickets_received(),
            )
        });
        let accepted = unsafe {
            super::super::accept_from_port(&raw mut *run.context, server.listener, port, 1)
        };
        let hello = run.hello(accepted.value);
        assert_eq!(hello.error, IoError::OK);
        let rows = [[ticket.value, ISSUED]];
        let keys = Buffer {
            data: rows.as_ptr().cast_mut().cast(),
            len: 1,
            capacity: 1,
        };
        let leaf = fixture("alpha.der");
        let secured = unsafe {
            hirsel_core_tls_accept_with_tickets(
                &raw mut *run.context,
                hello.value,
                &list(&[input(&leaf)]),
                identity,
                &list(&[]),
                &keys,
                0,
                0,
                0,
                2,
            )
        };
        assert_eq!(secured.error, IoError::OK);
        let sent = unsafe {
            hirsel_core_host_send_pair(
                &raw mut *run.context,
                secured.value | 2,
                &input(b"accepted"),
                &input(b""),
                0,
                0,
                0,
                3,
            )
        };
        assert_eq!((sent.error, sent.value), (IoError::OK, 8));
        run.release_halves(secured.value);
        client.joined()
    };
    assert_eq!(connect(run, ISSUED), (HandshakeKind::Full, 2));
    // Each full handshake issues two single-use client tickets. Rustls can use
    // the first after encryption stops, and offers the other after expiry.
    assert_eq!(
        connect(run, ISSUED + 12 * 3_600_000),
        (HandshakeKind::Resumed, 0)
    );
    assert_eq!(
        connect(run, ISSUED + 24 * 3_600_000),
        (HandshakeKind::Full, 0)
    );
    // An expired key cannot issue tickets for a later connection either.
    assert_eq!(connect(run, ISSUED), (HandshakeKind::Full, 2));
    TEST_TICKET_TIME_MS.store(0, Relaxed);
}
