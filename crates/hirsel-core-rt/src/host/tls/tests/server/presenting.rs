//! The client certificate laws (TLS-1): a `tls.connect_presenting` client
//! against the built `accept_verified` server.
use super::*;
use hirsel_rt_kernel::Joined;

/// The four big-endian words of a fixture's SHA-256, as `openssl x509
/// -outform der | sha256sum` wrote it.
fn digest_words(name: &str) -> [u64; 4] {
    let digest = String::from_utf8(fixture(&format!("{name}.sha256"))).unwrap();
    let digest = digest.trim();
    std::array::from_fn(|i| u64::from_str_radix(&digest[i * 16..i * 16 + 16], 16).unwrap())
}

/// What a client in a run of its own saw: its handshake outcome and peer
/// words, then its first receive's outcome and bytes after a success.
type Presented = (Outcome, [u64; 4], Option<(Outcome, Vec<u8>)>);

/// A `tls.connect_presenting` client of `name` at `port` in a run of its own
/// on another thread, under `Tls *.test` for the fixture CA, presenting
/// `leaf`'s DER with `key`'s PKCS#8 granted `uses`; `None` is a plain
/// `tls.connect`. The first value is the client socket's local port.
fn presenter(
    port: u16,
    name: &'static str,
    credential: Option<(&'static str, &'static str, &'static [u8])>,
) -> (u16, thread::JoinHandle<Presented>) {
    let (local, port_out) = mpsc::channel();
    let peer = thread::spawn(move || {
        let mut run = Run::new();
        let n = run.grant(&format!("Tls *.test 0-65535 Roots=sha256:{SERVER_CA_PIN}"));
        let key = run.connect(port);
        let fd = run.files.sockets.fd(key);
        let socket = unsafe { std::os::fd::BorrowedFd::borrow_raw(fd) }
            .try_clone_to_owned()
            .unwrap();
        local
            .send(TcpStream::from(socket).local_addr().unwrap().port())
            .unwrap();
        let roots = fixture("ca.pem");
        let connected = match credential {
            None => run.upgrade_with(n, key, name.as_bytes(), &roots),
            Some((leaf, key_name, uses)) => {
                let secret = run.serving_key(key_name, uses);
                run.present(
                    n,
                    key,
                    name,
                    &roots,
                    &fixture(&format!("{leaf}.der")),
                    secret,
                )
            }
        };
        let received = (connected.outcome.error == IoError::OK).then(|| {
            let stream = connected.outcome.value;
            let mut bytes = [0; 64];
            let (outcome, len) = super::read_tls_law(&mut run, stream, &mut bytes);
            run.release_halves(stream);
            (outcome, bytes[..len].to_vec())
        });
        (connected.outcome, connected.peer, received)
    });
    (port_out.recv().unwrap(), peer)
}

impl Run {
    fn upgrade_with(
        &mut self,
        n: u64,
        key: u64,
        name: &[u8],
        roots: &[u8],
    ) -> hirsel_rt_host::tls::ConnectOutcome {
        unsafe {
            super::upgrade(
                &raw mut *self.context,
                n,
                key,
                name,
                Some(roots),
                &[],
                0,
                0,
                0,
            )
        }
    }

    fn present(
        &mut self,
        n: u64,
        key: u64,
        name: &str,
        roots: &[u8],
        leaf: &[u8],
        secret: u64,
    ) -> hirsel_rt_host::tls::ConnectOutcome {
        let chain = [input(leaf)];
        unsafe {
            hirsel_rt_host::tls::hirsel_core_tls_connect_presenting_v1(
                &raw mut *self.context,
                n,
                key,
                &input(name.as_bytes()),
                1,
                &input(roots),
                &list(&chain),
                secret,
                &list(&[]),
                0,
                0,
                0,
                0,
                &mut 0,
                30,
            )
        }
    }
}

/// TLS-1's client certificate laws: a presenting client against the
/// `accept_verified` and `accept` servers, and its refusals before issue.
pub(super) fn presenting_client(run: &mut Run, server: &Server) {
    let roots = fixture("ca.pem");
    let n = run.grant(&format!(
        "TlsClient *.test {0}-{0} Roots=sha256:{SERVER_CA_PIN}",
        server.port
    ));
    let beta = fixture("beta.der");
    let presenting: &'static [u8] = b"mtls_client_id(beta.test)";

    // client_presents_to_verifier: the server verifies the client's leaf and
    // the client verifies the server's.
    for leaf in ["alpha", "alpha-ed25519", "alpha-rsa2048"] {
        let (port, client) = presenter(server.port, "beta.test", Some((leaf, leaf, presenting)));
        let key =
            unsafe { super::accept_from_port(&raw mut *run.context, server.listener, port, 1) };
        let hello = run.hello(key.value);
        assert_eq!(hello.error, IoError::OK);
        let secret = run.serving_key("beta", b"tls_serve");
        let accepted = run.serve_verified(n, hello.value, &[&beta], secret, &roots);
        assert_eq!(accepted.outcome.error, IoError::OK, "client leaf {leaf}");
        assert_eq!(run.verified_name(accepted.outcome.value | 2), b"alpha.test");
        assert_eq!(accepted.peer, digest_words(leaf));
        run.release_halves(accepted.outcome.value);
        let (outcome, peer, received) = client.joined();
        assert_eq!(outcome.error, IoError::OK);
        assert_eq!(peer, digest_words("beta"));
        let (eof, bytes) = received.unwrap();
        assert_eq!((eof.error, bytes.len()), (IoError::OK, 0));
    }

    // client_credential_never_dropped: a server that asks for nothing gives
    // Unrequested, and the server's first receive is the clean close.
    let (port, client) = presenter(
        server.port,
        "beta.test",
        Some(("alpha", "alpha", presenting)),
    );
    let key = unsafe { super::accept_from_port(&raw mut *run.context, server.listener, port, 1) };
    let hello = run.hello(key.value);
    let secret = run.serving_key("beta", b"tls_serve");
    let accepted = run.serve(hello.value, &[&beta], secret, &[]);
    assert_eq!(accepted.error, IoError::OK);
    let (outcome, _, received) = client.joined();
    assert_error(outcome, tls_failure(10, 0));
    assert!(received.is_none());
    let mut bytes = [0; 16];
    let (eof, len) = super::read_tls_law(run, accepted.value, &mut bytes);
    assert_eq!((eof.error, eof.value, len), (IoError::OK, 0, 0));
    run.release_halves(accepted.value);

    // A plain client sends no certificate: the server's Absent, and the
    // client's certificate_required alert (116) at its first receive.
    let (port, client) = presenter(server.port, "beta.test", None);
    let key = unsafe { super::accept_from_port(&raw mut *run.context, server.listener, port, 1) };
    let hello = run.hello(key.value);
    let secret = run.serving_key("beta", b"tls_serve");
    let accepted = run.serve_verified(n, hello.value, &[&beta], secret, &roots);
    assert_error(accepted.outcome, tls_failure(0, 5));
    let (outcome, _, received) = client.joined();
    assert_eq!(outcome.error, IoError::OK);
    assert_error(received.unwrap().0, tls_failure(4, 116));

    // A leaf that holds another key: Key before any byte, and the server's
    // hello reads the close.
    let (port, client) = presenter(
        server.port,
        "beta.test",
        Some(("alpha", "beta", presenting)),
    );
    let key = unsafe { super::accept_from_port(&raw mut *run.context, server.listener, port, 1) };
    let (outcome, _, _) = client.joined();
    assert_error(outcome, tls_failure(8, 0));
    assert_error(run.hello(key.value), tls_failure(5, 0));

    // client_identity_stays_in_pattern: a name outside the key's patterns,
    // and a key without the use, are Denied before any host call or byte.
    let n = run.grant(&format!("Tls *.test 0-65535 Roots=sha256:{SERVER_CA_PIN}"));
    let alpha = fixture("alpha.der");
    for (name, uses) in [
        ("alpha.test", presenting),
        ("beta.test", b"tls_serve".as_slice()),
    ] {
        let tcp = listener();
        let key = run.connect(tcp.local_addr().unwrap().port());
        let mut peer = crate::loopback::accept_local(&tcp).unwrap();
        let secret = run.serving_key("alpha", uses);
        hirsel_rt_host::os::probe::CALLS.set(Some(Vec::new()));
        let outcome = run.present(n, key, name, &roots, &alpha, secret);
        let calls = hirsel_rt_host::os::probe::CALLS.take().unwrap();
        assert_error(outcome.outcome, DENIED);
        assert!(calls.is_empty(), "{calls:?}");
        let mut received = Vec::new();
        peer.read_to_end(&mut received).unwrap();
        assert_eq!(received, b"");
    }
}

/// The extension types of the ClientHello at the front of `wire`, and the
/// body of its `supported_versions` (RFC 8446 §4.1.2, §4.2.1).
fn hello_extensions(wire: &[u8]) -> (Vec<u16>, Vec<u8>) {
    assert_eq!((wire[0], wire[5]), (22, 1), "a ClientHello record");
    let body = &wire[9..];
    let u16_at = |at: usize| usize::from(u16::from_be_bytes([body[at], body[at + 1]]));
    let mut at = 2 + 32;
    at += 1 + usize::from(body[at]);
    at += 2 + u16_at(at);
    at += 1 + usize::from(body[at]);
    let end = at + 2 + u16_at(at);
    at += 2;
    let (mut types, mut versions) = (Vec::new(), Vec::new());
    while at < end {
        let (kind, len) = (u16_at(at) as u16, u16_at(at + 2));
        if kind == 43 {
            versions = body[at + 4..at + 4 + len].to_vec();
        }
        types.push(kind);
        at += 4 + len;
    }
    (types, versions)
}

/// A socket that keeps what it reads.
struct Recording(TcpStream, Vec<u8>);

impl Read for Recording {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = self.0.read(buf)?;
        self.1.extend_from_slice(&buf[..n]);
        Ok(n)
    }
}

impl Write for Recording {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.write(buf)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.0.flush()
    }
}

/// client_certificate_is_never_cleartext: against a rustls server that
/// requires a client certificate and issues tickets, two presenting
/// handshakes to one name each offer TLS 1.3 alone and no pre_shared_key.
pub(super) fn presenting_hellos() {
    let mut roots = RootCertStore::empty();
    roots
        .add(CertificateDer::from_pem_slice(&fixture("ca.pem")).unwrap())
        .unwrap();
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let verifier = rustls::server::WebPkiClientVerifier::builder_with_provider(
        Arc::new(roots),
        provider.clone(),
    )
    .build()
    .unwrap();
    let config = Arc::new(
        rustls::ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_client_cert_verifier(verifier)
            .with_single_cert(
                vec![CertificateDer::from(fixture("beta.der"))],
                PrivateKeyDer::Pkcs8(fixture("beta.p8").into()),
            )
            .unwrap(),
    );
    let tcp = listener();
    let port = tcp.local_addr().unwrap().port();
    let server = thread::spawn(move || {
        (0..2)
            .map(|_| {
                let socket = crate::loopback::accept_local(&tcp).unwrap();
                let connection = ServerConnection::new(config.clone()).unwrap();
                let mut stream = StreamOwned::new(connection, Recording(socket, Vec::new()));
                while stream.conn.is_handshaking() {
                    stream.conn.complete_io(&mut stream.sock).unwrap();
                }
                stream.conn.send_close_notify();
                stream.conn.complete_io(&mut stream.sock).unwrap();
                std::mem::take(&mut stream.sock.1)
            })
            .collect::<Vec<_>>()
    });
    for _ in 0..2 {
        let presenting: &'static [u8] = b"mtls_client_id(beta.test)";
        let (_, client) = presenter(port, "beta.test", Some(("alpha", "alpha", presenting)));
        let (outcome, _, received) = client.joined();
        assert_eq!(outcome.error, IoError::OK);
        assert_eq!(received.unwrap().0.error, IoError::OK);
    }
    for wire in server.joined() {
        let (types, versions) = hello_extensions(&wire);
        assert_eq!(versions, [2, 3, 4], "supported_versions: TLS 1.3 alone");
        assert!(!types.contains(&41), "pre_shared_key in {types:?}");
    }
}
