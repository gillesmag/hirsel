//! TLS-9's server half against the OS provider, with a rustls client: the
//! TL3 and TL7 server cases, TL19's before-issue chain cases and its key
//! kinds, TL21, client certificates, and TLS-1's presenting client against
//! them. The openssl-client laws are in tools/tests/tls_serve.py.
use super::*;
use hirsel_rt_host::net::{DENIED, tls_failure};
use hirsel_rt_host::provider::TLS_ACCEPT;
use hirsel_rt_host::tls_server::{
    hirsel_core_host_tls_hello, hirsel_core_tls_accept, hirsel_core_tls_accept_verified,
    hirsel_core_tls_alpn_offers, hirsel_core_tls_server_name, hirsel_core_tls_verified_name,
};
use hirsel_rt_kernel::provider::Buffer;
use hirsel_rt_kernel::provider::IoError;
use hirsel_rt_kernel::provider::Outcome;
use hirsel_rt_kernel::tasks::continuations::task_waits_for_provider;
use rustls::{ClientConfig, ClientConnection, RootCertStore, pki_types::ServerName};
use std::ptr;

mod presenting;
mod tickets;
use presenting::{presenting_client, presenting_hellos};

macro_rules! fixtures {
    ($($name:literal),*) => {
        fn fixture(name: &str) -> Vec<u8> {
            match name {
                $($name => include_bytes!(concat!("../../../../testdata/tls/server/", $name)).to_vec(),)*
                _ => panic!("no fixture {name}"),
            }
        }
    };
}

fixtures!(
    "ca.pem",
    "pad-over.der",
    "alpha.der",
    "alpha.p8",
    "alpha.sha256",
    "beta.der",
    "beta.p8",
    "beta.sha256",
    "alpha-ed25519.der",
    "alpha-ed25519.p8",
    "alpha-ed25519.sha256",
    "alpha-rsa2048.der",
    "alpha-rsa2048.p8",
    "alpha-rsa2048.sha256",
    "alpha-p384.der",
    "alpha-p384.p8",
    "alpha-rsa1024.der",
    "alpha-rsa1024.p8"
);

/// What the client saw: the handshake's failure, or its ALPN, the leaf the
/// server sent and the application bytes before the close.
type Seen = Result<(Option<Vec<u8>>, Vec<u8>, Vec<u8>), rustls::Error>;

struct Client {
    port: u16,
    peer: thread::JoinHandle<Seen>,
}

/// A rustls client trusting the server CA, sending `sni` (none when `None`)
/// and offering `alpn`; it verifies the leaf for alpha.test without SNI.
fn client(port: u16, sni: Option<&'static str>, alpn: &[&[u8]]) -> Client {
    certified_client(port, sni, alpn, None)
}

/// `client`, presenting the fixture CA's leaf and key for `certificate`.
fn certified_client(
    port: u16,
    sni: Option<&'static str>,
    alpn: &[&[u8]],
    certificate: Option<&str>,
) -> Client {
    let mut roots = RootCertStore::empty();
    roots
        .add(CertificateDer::from_pem_slice(&fixture("ca.pem")).unwrap())
        .unwrap();
    let config =
        ClientConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
            .with_protocol_versions(&[&rustls::version::TLS13])
            .unwrap()
            .with_root_certificates(roots);
    let mut config = match certificate {
        None => config.with_no_client_auth(),
        Some(name) => config
            .with_client_auth_cert(
                vec![CertificateDer::from(fixture(&format!("{name}.der")))],
                PrivateKeyDer::Pkcs8(fixture(&format!("{name}.p8")).into()),
            )
            .unwrap(),
    };
    config.alpn_protocols = alpn.iter().map(|p| p.to_vec()).collect();
    config.enable_sni = sni.is_some();
    let name = ServerName::try_from(sni.unwrap_or("alpha.test")).unwrap();
    let socket = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
    let local = socket.local_addr().unwrap().port();
    let peer = thread::spawn(move || {
        let connection = ClientConnection::new(Arc::new(config), name).unwrap();
        let mut stream = StreamOwned::new(connection, socket);
        while stream.conn.is_handshaking() {
            if let Err(error) = stream.conn.complete_io(&mut stream.sock) {
                let text = format!("{error:?}");
                return Err(error
                    .into_inner()
                    .and_then(|inner| inner.downcast::<rustls::Error>().ok())
                    .map_or(rustls::Error::General(text), |e| *e));
            }
        }
        let protocol = stream.conn.alpn_protocol().map(<[u8]>::to_vec);
        let leaf = stream.conn.peer_certificates().unwrap()[0].to_vec();
        let mut received = Vec::new();
        let _ = stream.read_to_end(&mut received);
        Ok((protocol, leaf, received))
    });
    Client { port: local, peer }
}

fn list(items: &[Buffer]) -> Buffer {
    Buffer {
        data: items.as_ptr().cast_mut().cast(),
        len: items.len(),
        capacity: 0,
    }
}

fn alert(description: AlertDescription) -> Result<(), rustls::Error> {
    Err(rustls::Error::AlertReceived(description))
}

struct Server {
    listener: u64,
    port: u16,
}

impl Run {
    fn serving(&mut self) -> Server {
        let socket = unsafe {
            hirsel_core_host_listen(&raw mut *self.context, self.net, 0, 0, 0x7f000001, 0, 8, 1)
        };
        assert_eq!(socket.error, IoError::OK);
        Server {
            listener: socket.value,
            port: socket.port,
        }
    }

    fn take(&mut self, server: &Server, client: &Client) -> u64 {
        let accepted = unsafe {
            super::accept_from_port(&raw mut *self.context, server.listener, client.port, 1)
        };
        accepted.value
    }

    fn hello(&mut self, key: u64) -> Outcome {
        unsafe { hirsel_core_host_tls_hello(&raw mut *self.context, key, 0, 0, 0, 20) }
    }

    fn server_name(&mut self, hello: u64) -> Vec<u8> {
        let outcome = unsafe { hirsel_core_tls_server_name(&raw mut *self.context, hello, 0) };
        unsafe {
            hirsel_rt_host::tls::bytes(
                &*(outcome.value as *const hirsel_rt_kernel::provider::Buffer),
            )
        }
        .to_vec()
    }

    fn alpn_offers(&mut self, hello: u64) -> Vec<Vec<u8>> {
        let outcome = unsafe { hirsel_core_tls_alpn_offers(&raw mut *self.context, hello, 0) };
        let list = unsafe { &*(outcome.value as *const hirsel_rt_kernel::provider::Buffer) };
        (0..list.len)
            .map(|i| {
                unsafe { hirsel_rt_host::tls::bytes(&*list.data.cast::<Buffer>().add(i)) }.to_vec()
            })
            .collect()
    }

    fn serve(&mut self, hello: u64, chain: &[&[u8]], secret: u64, alpn: &[&[u8]]) -> Outcome {
        let chain: Vec<_> = chain.iter().map(|der| input(der)).collect();
        let alpn: Vec<_> = alpn.iter().map(|p| input(p)).collect();
        unsafe {
            hirsel_core_tls_accept(
                &raw mut *self.context,
                hello,
                &list(&chain),
                secret,
                &list(&alpn),
                0,
                0,
                0,
                21,
            )
        }
    }

    fn serve_verified(
        &mut self,
        n: u64,
        hello: u64,
        chain: &[&[u8]],
        secret: u64,
        roots: &[u8],
    ) -> hirsel_rt_host::tls::ConnectOutcome {
        let chain: Vec<_> = chain.iter().map(|der| input(der)).collect();
        unsafe {
            hirsel_core_tls_accept_verified(
                &raw mut *self.context,
                n,
                hello,
                &list(&chain),
                secret,
                &input(roots),
                &list(&[]),
                0,
                0,
                0,
                28,
            )
        }
    }

    fn verified_name(&mut self, write: u64) -> Vec<u8> {
        let outcome = unsafe { hirsel_core_tls_verified_name(&raw mut *self.context, write, 0) };
        unsafe { hirsel_rt_host::tls::bytes(&*(outcome.value as *const Buffer)) }.to_vec()
    }

    fn serving_key(&mut self, name: &str, uses: &[u8]) -> u64 {
        self.seal_secret(&fixture(&format!("{name}.p8")), uses)
    }
}

/// A served handshake: hello, then accept with `name`'s leaf and key, then
/// `hi` and the close. The leaf is what the client received.
fn served(run: &mut Run, server: &Server, name: &str, offered: &[&[u8]], alpn: &[&[u8]]) -> u64 {
    let client = client(server.port, Some("alpha.test"), offered);
    let key = run.take(server, &client);
    let hello = run.hello(key);
    assert_eq!(hello.error, IoError::OK);
    assert_eq!(run.server_name(hello.value), b"alpha.test");
    // The offers are the client's, byte for byte and in its order.
    assert_eq!(run.alpn_offers(hello.value), offered);
    let leaf = fixture(&format!("{name}.der"));
    let secret = run.serving_key(name, b"tls_serve");
    let accepted = run.serve(hello.value, &[&leaf], secret, alpn);
    assert_eq!(accepted.error, IoError::OK, "{name}");
    let receipt = run.files.tls_peer_evidence(accepted.value).unwrap();
    assert_eq!(receipt.version, rustls::ProtocolVersion::TLSv1_3);
    assert_eq!(receipt.group, Some(rustls::NamedGroup::X25519));
    assert!(receipt.name.is_none());
    let sent = unsafe {
        hirsel_core_host_send_pair(
            &raw mut *run.context,
            accepted.value | 2,
            &input(b"hi"),
            &input(b""),
            0,
            0,
            0,
            22,
        )
    };
    assert_eq!((sent.error, sent.value), (IoError::OK, 2));
    run.release_halves(accepted.value);
    let (protocol, got, received) = client.peer.join().unwrap().unwrap();
    assert_eq!(got, leaf, "{name}");
    assert_eq!(received, b"hi");
    // RFC 7301 §3.2 with server preference: written is the index plus one.
    let expected = protocol.map_or(0, |p| alpn.iter().position(|a| *a == p).unwrap() as u64 + 1);
    assert_eq!(accepted.written, expected);
    accepted.written
}

/// A refusal at `accept`: the verdict, the client's alert, and the
/// descriptor count back to its value before the connection (TL7).
fn refused(run: &mut Run, server: &Server, chain: &[&[u8]], secret: u64, expected: Outcome) {
    let before = fds();
    let client = client(server.port, Some("alpha.test"), &[]);
    let key = run.take(server, &client);
    let hello = run.hello(key);
    assert_eq!(hello.error, IoError::OK);
    let outcome = run.serve(hello.value, chain, secret, &[]);
    assert_error(outcome, expected);
    assert_eq!(
        client.peer.join().unwrap().map(|_| ()),
        alert(AlertDescription::InternalError)
    );
    assert_eq!(fds(), before);
}

fn handshakes(run: &mut Run, server: &Server) {
    let (h2, http) = (b"h2".as_slice(), b"http/1.1".as_slice());
    assert_eq!(served(run, server, "alpha", &[h2, http], &[http, h2]), 1);
    // RFC 8701: a GREASE name, not UTF-8, reads back unchanged.
    let grease = [0xfa, 0xfa].as_slice();
    assert_eq!(
        served(run, server, "alpha", &[h2, http, grease], &[http, h2]),
        1
    );
    assert_eq!(served(run, server, "alpha", &[h2], &[http, h2]), 2);
    assert_eq!(served(run, server, "alpha", &[], &[http, h2]), 0);
    assert_eq!(served(run, server, "alpha", &[h2], &[]), 0);
    // TL18's other kinds.
    served(run, server, "alpha-ed25519", &[], &[]);
    served(run, server, "alpha-rsa2048", &[], &[]);
    // A client with no SNI reads as the empty name.
    let client = client(server.port, None, &[]);
    let key = run.take(server, &client);
    let hello = run.hello(key);
    assert_eq!(hello.error, IoError::OK);
    assert_eq!(run.server_name(hello.value), b"");
    let leaf = fixture("alpha.der");
    let secret = run.serving_key("alpha", b"tls_serve");
    let accepted = run.serve(hello.value, &[&leaf], secret, &[]);
    assert_eq!(accepted.error, IoError::OK);
    // TL21 with no SNI: the server half authorizes no secret.
    server_half_refusals(run, accepted.value);
    run.release_halves(accepted.value);
    let (_, got, _) = client.peer.join().unwrap().unwrap();
    assert_eq!(got, leaf);
}

/// TL21: on a server's write half, `send_secret` (with and without
/// secrets), SCRAM and `scram_final_len` are `Denied` with no provider call.
fn server_half_refusals(run: &mut Run, key: u64) {
    let named = run.seal_secret(b"BCD", b"tls_send(alpha.test)");
    let words = |words: &[u64]| Buffer {
        data: words.as_ptr().cast_mut().cast(),
        len: words.len(),
        capacity: 0,
    };
    hirsel_rt_host::os::probe::CALLS.set(Some(Vec::new()));
    for secrets in [&[named][..], &[]] {
        let marks: &[u64] = if secrets.is_empty() {
            &[]
        } else {
            &[1, 0, 0, 0]
        };
        let sent = unsafe {
            hirsel_core_host_send_secret(
                &raw mut *run.context,
                key | 2,
                &input(b"AE"),
                &words(secrets),
                &words(marks),
                0,
                0,
                0,
                23,
            )
        };
        assert_eq!(sent.error, DENIED.error);
    }
    assert_eq!(
        run.scram_send(
            key,
            named,
            b"n,,n=user,r=abc",
            b"r=abcdef,s=QSXCR+Q6sek8bf92,i=4096"
        )
        .error,
        DENIED.error
    );
    assert_eq!(
        run.scram_len(
            key,
            b"n,,n=user,r=abc",
            b"r=abcdef,s=QSXCR+Q6sek8bf92,i=4096"
        )
        .error,
        DENIED.error
    );
    let calls = hirsel_rt_host::os::probe::CALLS.take().unwrap();
    assert!(calls.is_empty(), "{calls:?}");
}

fn tl21(run: &mut Run, server: &Server) {
    let client = client(server.port, Some("alpha.test"), &[]);
    let key = run.take(server, &client);
    let hello = run.hello(key);
    let leaf = fixture("alpha.der");
    let secret = run.serving_key("alpha", b"tls_serve");
    let accepted = run.serve(hello.value, &[&leaf], secret, &[]);
    assert_eq!(accepted.error, IoError::OK);
    server_half_refusals(run, accepted.value);
    let context = &raw mut *run.context;
    let joined =
        unsafe { hirsel_core_net_join(context, accepted.value | 2, accepted.value | 1, 24) };
    assert_ne!(joined.error, IoError::OK);
    run.release_halves(accepted.value);
    let (_, _, received) = client.peer.join().unwrap().unwrap();
    assert_eq!(received, b"");
}

/// The fixture CA's PEM digest, which a `TlsClient` rule pins.
const SERVER_CA_PIN: &str = "924ed5617f2b56749a7b1f2174d95109b7d9bddea17112055571e714f6dc7b4e";

/// `send_secret` of `BCD` granted `tls_send(alpha.test)` at offset 1 of
/// `AE`, with the probe's host calls.
fn send_alpha_secret(run: &mut Run, key: u64) -> (Outcome, Vec<hirsel_rt_host::os::probe::Call>) {
    let named = run.seal_secret(b"BCD", b"tls_send(alpha.test)");
    let (secrets, marks) = ([named], [1u64, 0, 0, 0]);
    let words = |words: &[u64]| Buffer {
        data: words.as_ptr().cast_mut().cast(),
        len: words.len(),
        capacity: 0,
    };
    hirsel_rt_host::os::probe::CALLS.set(Some(Vec::new()));
    let sent = unsafe {
        hirsel_core_host_send_secret(
            &raw mut *run.context,
            key | 2,
            &input(b"AE"),
            &words(&secrets),
            &words(&marks),
            0,
            0,
            0,
            29,
        )
    };
    (sent, hirsel_rt_host::os::probe::CALLS.take().unwrap())
}

/// TLS-9 client certificates: a client verified under `TlsClient *.test`
/// gets its certificate's name, and only that name authorizes a secret.
fn client_certificates(run: &mut Run, server: &Server) {
    let roots = fixture("ca.pem");
    let n = run.grant(&format!(
        "TlsClient *.test {0}-{0} Roots=sha256:{SERVER_CA_PIN}",
        server.port
    ));
    let leaf = fixture("alpha.der");
    let mut verified = |run: &mut Run, certificate| {
        let client = certified_client(server.port, Some("alpha.test"), &[], certificate);
        let key = run.take(server, &client);
        let hello = run.hello(key);
        assert_eq!(hello.error, IoError::OK);
        let secret = run.serving_key("alpha", b"tls_serve");
        let outcome = run.serve_verified(n, hello.value, &[&leaf], secret, &roots);
        (client, outcome)
    };

    // 1. A client with no certificate: certificate_required, then Absent.
    let (client, outcome) = verified(run, None);
    assert_error(outcome.outcome, tls_failure(0, 5));
    // TLS 1.3: the client finishes before the server's verdict reaches it.
    let (_, _, received) = client.peer.join().unwrap().unwrap();
    assert_eq!(received, b"");

    // 2. A beta.test client completes, but a secret for alpha.test is
    // Denied with no host call and the peer receives no byte.
    let (client, outcome) = verified(run, Some("beta"));
    assert_eq!(outcome.outcome.error, IoError::OK);
    let key = outcome.outcome.value;
    assert_eq!(run.verified_name(key | 2), b"beta.test");
    let (sent, calls) = send_alpha_secret(run, key);
    assert_eq!(sent.error, DENIED.error);
    assert!(calls.is_empty(), "{calls:?}");
    run.release_halves(key);
    let (_, _, received) = client.peer.join().unwrap().unwrap();
    assert_eq!(received, b"");

    // 3. An alpha.test client receives the message with the secret in it.
    let (client, outcome) = verified(run, Some("alpha"));
    assert_eq!(outcome.outcome.error, IoError::OK);
    let key = outcome.outcome.value;
    let (sent, _) = send_alpha_secret(run, key);
    assert_eq!(sent.error, IoError::OK);
    run.release_halves(key);
    let (_, _, received) = client.peer.join().unwrap().unwrap();
    assert_eq!(received, b"ABCDE");
}

/// TL19 and TL7: chains refused before issue, and keys refused at it.
fn refusals(run: &mut Run, server: &Server) {
    let (alpha, over) = (fixture("alpha.der"), fixture("pad-over.der"));
    let key = run.serving_key("alpha", b"tls_serve");
    let mut trailing = alpha.clone();
    trailing.push(0);
    let nine = [alpha.as_slice(); 9];
    let empty_sequence: &[u8] = &[0x30, 0x00];
    for chain in [
        &[][..],
        &nine,
        &[&trailing],
        &[&alpha, &over],
        &[empty_sequence],
    ] {
        hirsel_rt_host::os::probe::CALLS.set(Some(Vec::new()));
        refused(run, server, chain, key, tls_failure(7, 0));
        let calls = hirsel_rt_host::os::probe::CALLS.take().unwrap();
        assert!(calls.iter().all(|call| call.1 != TLS_ACCEPT), "{calls:?}");
    }
    // Alpha's chain with beta's key, a key that is not PKCS#8, and the two
    // kinds `sign` does not hold: P-384 and RSA-1024.
    let beta_key = run.serving_key("beta", b"tls_serve");
    refused(run, server, &[&alpha], beta_key, tls_failure(8, 0));
    let raw = run.seal_secret(&fixture("alpha.der"), b"tls_serve");
    refused(run, server, &[&alpha], raw, tls_failure(8, 0));
    for name in ["alpha-p384", "alpha-rsa1024"] {
        let key = run.serving_key(name, b"tls_serve");
        let leaf = fixture(&format!("{name}.der"));
        refused(run, server, &[&leaf], key, tls_failure(8, 0));
    }
    // TL3: a key granted sign(p256) without tls_serve.
    let signing = run.serving_key("alpha", b"sign(p256)");
    hirsel_rt_host::os::probe::CALLS.set(Some(Vec::new()));
    refused(run, server, &[&alpha], signing, DENIED);
    let calls = hirsel_rt_host::os::probe::CALLS.take().unwrap();
    assert!(calls.iter().all(|call| call.1 != TLS_ACCEPT), "{calls:?}");
}

/// TL3: `hello` takes only a socket a host TCP listener accepted.
fn hello_authority(run: &mut Run) {
    let tcp = listener();
    let port = tcp.local_addr().unwrap().port();
    let key = run.connect(port);
    let _peer = crate::loopback::accept_local(&tcp).unwrap();
    hirsel_rt_host::os::probe::CALLS.set(Some(Vec::new()));
    let hello = run.hello(key);
    let calls = hirsel_rt_host::os::probe::CALLS.take().unwrap();
    assert_error(hello, DENIED);
    assert!(calls.is_empty(), "{calls:?}");
}

struct Parked {
    key: u64,
    outcome: Outcome,
}

unsafe extern "C" fn parked_hello(context: *mut Context, _: *mut u8, input: *mut u8) -> u8 {
    unsafe {
        let scenario = input.cast::<*mut Parked>().read();
        (*scenario).outcome = hirsel_core_host_tls_hello(context, (*scenario).key, 0, 0, 0, 26);
    }
    0
}

unsafe extern "C" fn cancel_hello(context: *mut Context, _: *mut u8, input: *mut u8) -> u8 {
    unsafe {
        let mut scenario = input.cast::<*mut Parked>().read();
        let child = hirsel_core_spawn(
            context,
            0,
            8192,
            (&raw mut scenario).cast(),
            parked_hello,
            crate::tasks_tests::layout::<*mut Parked, ()>(0),
            5,
        );
        assert!(!child.task.is_null());
        checkpoint();
        assert!(task_waits_for_provider(child.task));
        hirsel_core_cancel(context, child.task);
        let joined = hirsel_core_join(context, child.task, std::ptr::null_mut(), 5);
        assert_eq!((joined.kind, joined.status), (0, 0));
    }
    0
}

/// TL7: cancel during `hello` and a deadline during it on a client that
/// never sends, a deadline during `accept` on a client that never finishes,
/// and a dropped `Hello`: each leaves the descriptor count where it was.
fn release(run: &mut Run, server: &Server) {
    let before = fds();
    let accept_silent = |run: &mut Run| {
        let silent = TcpStream::connect((Ipv4Addr::LOCALHOST, server.port)).unwrap();
        let port = silent.local_addr().unwrap().port();
        let accepted =
            unsafe { super::accept_from_port(&raw mut *run.context, server.listener, port, 1) };
        (silent, accepted.value)
    };
    let (silent, key) = accept_silent(run);
    let at = run.now() + 2_000_000;
    let timed =
        unsafe { hirsel_core_host_tls_hello(&raw mut *run.context, key, 1, run.clock, at, 25) };
    assert_eq!(timed.error.tag, 6);
    drop(silent);
    assert_eq!(fds(), before);

    let (silent, key) = accept_silent(run);
    let mut scenario = Parked {
        key,
        outcome: Outcome::default(),
    };
    let mut parked = &raw mut scenario;
    unsafe {
        hirsel_rt_kernel::causes::task_start(&mut run.context).unwrap();
        let status = run_root(
            &raw mut *run.context,
            cancel_hello,
            (&raw mut parked).cast(),
            std::ptr::null_mut(),
            size_of::<*mut Parked>(),
            0,
            Default::default(),
        );
        assert_eq!(status, 0);
    }
    assert_eq!(scenario.outcome.error.tag, 7);
    drop(silent);
    assert_eq!(fds(), before);

    // A client that sends its ClientHello and never its Finished.
    let mut roots = RootCertStore::empty();
    roots
        .add(CertificateDer::from_pem_slice(&fixture("ca.pem")).unwrap())
        .unwrap();
    let config =
        ClientConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
            .with_protocol_versions(&[&rustls::version::TLS13])
            .unwrap()
            .with_root_certificates(roots)
            .with_no_client_auth();
    let mut stalled = ClientConnection::new(
        Arc::new(config),
        ServerName::try_from("alpha.test").unwrap(),
    )
    .unwrap();
    let (mut socket, key) = accept_silent(run);
    stalled.write_tls(&mut socket).unwrap();
    let hello = run.hello(key);
    assert_eq!(hello.error, IoError::OK);
    let leaf = fixture("alpha.der");
    let secret = run.serving_key("alpha", b"tls_serve");
    let chain = [input(&leaf)];
    let at = run.now() + 20_000_000;
    let timed = unsafe {
        hirsel_rt_host::tls_server::hirsel_core_tls_accept(
            &raw mut *run.context,
            hello.value,
            &list(&chain),
            secret,
            &list(&[]),
            1,
            run.clock,
            at,
            27,
        )
    };
    assert_eq!(timed.error.tag, 6);
    drop(socket);
    assert_eq!(fds(), before);

    let client = client(server.port, Some("gamma.test"), &[]);
    let key = run.take(server, &client);
    let hello = run.hello(key);
    assert_eq!(run.server_name(hello.value), b"gamma.test");
    run.release(hello.value);
    assert_eq!(
        client.peer.join().unwrap().map(|_| ()),
        alert(AlertDescription::UnrecognisedName)
    );
    assert_eq!(fds(), before);
}

#[test]
fn tls_server_loopback_laws() {
    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "host::tls::tests::server::tls_server_loopback_child",
            "--nocapture",
        ])
        .env("TLS_SERVER_LOOPBACK_CHILD", "1")
        // Loopback skips zero-copy under `auto`; these laws hold the server's
        // records to the io_uring zero-copy send path, as the client's are.
        .env(hirsel_core_net::SEND_ZC_ENV, "always")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

/// Per-identity server TLS cache law (TLS-9): catches per-accept PKCS#8 parses,
/// ServerConfig rebuilds, KEK unwraps on accept, stale cache hits after
/// designation release (including slot reuse), and mismatched-leaf cache hits.
fn identity_cache_laws(run: &mut Run, server: &Server) {
    let stats = |run: &Run| {
        hirsel_rt_host::os_tls::Cache::run(run.files.registry.run_grants()).server_stats()
    };
    let leaf = fixture("alpha.der");
    let beta_leaf = fixture("beta.der");
    let http = b"http/1.1".as_slice();

    // Unwrap once under a KEK (as std.https.install does), never on accept.
    let kek = run.seal_secret(&[0x5au8; 32], b"wrap");
    let raw_key = run.serving_key("alpha", b"tls_serve");
    let mut blob = vec![0u8; 512];
    let mut blob_buf = Buffer {
        data: blob.as_mut_ptr(),
        len: 0,
        capacity: blob.len(),
    };
    let wrapped = unsafe {
        hirsel_rt_host::secret::key::hirsel_core_secret_wrap(
            &raw mut *run.context,
            kek,
            raw_key,
            &raw mut blob_buf,
            30,
        )
    };
    assert_eq!(wrapped.error, IoError::OK);
    blob.truncate(blob_buf.len);
    unsafe {
        hirsel_rt_host::secret::hirsel_core_secret_drop(&raw mut *run.context, raw_key);
    }

    let accept_once = |run: &mut Run, handle: u64| {
        let client = client(server.port, Some("alpha.test"), &[http]);
        let key = run.take(server, &client);
        let hello = run.hello(key);
        assert_eq!(hello.error, IoError::OK);
        let accepted = run.serve(hello.value, &[&leaf], handle, &[http]);
        assert_eq!(accepted.error, IoError::OK);
        let sent = unsafe {
            hirsel_core_host_send_pair(
                &raw mut *run.context,
                accepted.value | 2,
                &input(b"hi"),
                &input(b""),
                0,
                0,
                0,
                32,
            )
        };
        assert_eq!((sent.error, sent.value), (IoError::OK, 2));
        run.release_halves(accepted.value);
        let (protocol, got, received) = client.peer.join().unwrap().unwrap();
        assert_eq!(protocol.as_deref(), Some(http));
        assert_eq!(got, leaf);
        assert_eq!(received, b"hi");
    };

    let unwrap_once = |run: &mut Run| {
        let unwrapped = unsafe {
            hirsel_rt_host::secret::key::hirsel_core_secret_unwrap(
                &raw mut *run.context,
                kek,
                &input(&blob),
                &input(b"tls_serve"),
                31,
            )
        };
        assert_eq!(unwrapped.error, IoError::OK);
        unwrapped.value
    };

    // Edge flow (`std.https.accept`): each accept calls `secret.unwrap`, `tls.accept`,
    // and drops its temporary Secret. Accept #1 does 1 KEK unwrap + 1 PKCS#8 parse +
    // 1 ServerConfig build; Accept #2 does 0 KEK unwraps, 0 PKCS#8 parses, 0 config builds.
    let s0 = stats(run);
    let temp1 = unwrap_once(run);
    accept_once(run, temp1);
    unsafe {
        hirsel_rt_host::secret::hirsel_core_secret_drop(&raw mut *run.context, temp1);
    }
    let s1 = stats(run);
    assert_eq!(s1.kek_unwraps - s0.kek_unwraps, 1);
    assert_eq!(s1.unwrap_cache_hits - s0.unwrap_cache_hits, 0);
    assert_eq!(s1.pkcs8_parses - s0.pkcs8_parses, 1);
    assert_eq!(s1.config_builds - s0.config_builds, 1);
    assert_eq!(s1.cache_hits - s0.cache_hits, 0);
    assert_eq!(s1.cached_identities, s0.cached_identities + 1);

    let temp2 = unwrap_once(run);
    accept_once(run, temp2);
    unsafe {
        hirsel_rt_host::secret::hirsel_core_secret_drop(&raw mut *run.context, temp2);
    }
    let s2 = stats(run);
    assert_eq!(s2.kek_unwraps - s1.kek_unwraps, 0);
    assert_eq!(s2.unwrap_cache_hits - s1.unwrap_cache_hits, 1);
    assert_eq!(s2.pkcs8_parses - s1.pkcs8_parses, 0);
    assert_eq!(s2.config_builds - s1.config_builds, 0);
    assert_eq!(s2.cache_hits - s1.cache_hits, 1);
    assert_eq!(s2.cached_identities, s1.cached_identities);

    // Mismatched leaf under the unwrapped identity must miss and refuse as Tls(Key).
    let temp3 = unwrap_once(run);
    refused(run, server, &[&beta_leaf], temp3, tls_failure(8, 0));
    unsafe {
        hirsel_rt_host::secret::hirsel_core_secret_drop(&raw mut *run.context, temp3);
    }

    // Dropping the KEK immediately evicts both the unwrap cache and the compiled server identity.
    unsafe {
        hirsel_rt_host::secret::hirsel_core_secret_drop(&raw mut *run.context, kek);
    }
    assert_eq!(stats(run).unwrap_cache_entries, s0.unwrap_cache_entries);
    assert_eq!(stats(run).cached_identities, s0.cached_identities);

    // Direct designation (non-unwrapped): first accept compiles once, shared holder hits,
    // dropping extra holder keeps entry alive, last holder drop evicts immediately, and
    // slot reuse under a fresh designation recompiles instead of hitting stale cache.
    let direct = run.serving_key("alpha", b"tls_serve");
    let d0 = stats(run);
    accept_once(run, direct);
    let d1 = stats(run);
    assert_eq!(d1.pkcs8_parses - d0.pkcs8_parses, 1);
    assert_eq!(d1.config_builds - d0.config_builds, 1);
    assert_eq!(d1.cached_identities, d0.cached_identities + 1);

    let shared =
        unsafe { hirsel_rt_host::secret::hirsel_core_secret_share(&raw mut *run.context, direct) };
    accept_once(run, shared);
    let d2 = stats(run);
    assert_eq!(d2.pkcs8_parses - d1.pkcs8_parses, 0);
    assert_eq!(d2.config_builds - d1.config_builds, 0);
    assert_eq!(d2.cache_hits - d1.cache_hits, 1);
    unsafe {
        hirsel_rt_host::secret::hirsel_core_secret_drop(&raw mut *run.context, shared);
    }
    assert_eq!(stats(run).cached_identities, d1.cached_identities);
    unsafe {
        hirsel_rt_host::secret::hirsel_core_secret_drop(&raw mut *run.context, direct);
    }
    assert_eq!(stats(run).cached_identities, d0.cached_identities);

    let fresh = run.serving_key("alpha", b"tls_serve");
    let d3 = stats(run);
    accept_once(run, fresh);
    let d4 = stats(run);
    assert_eq!(d4.pkcs8_parses - d3.pkcs8_parses, 1);
    assert_eq!(d4.config_builds - d3.config_builds, 1);
    assert_eq!(d4.cache_hits - d3.cache_hits, 0);
    unsafe {
        hirsel_rt_host::secret::hirsel_core_secret_drop(&raw mut *run.context, fresh);
    }
    assert_eq!(stats(run).cached_identities, d0.cached_identities);
}

/// Server records seal into the session's transmit slot and send it with
/// SEND_ZC (TLS-9, TLS-2). Bug caught: an accepted stream that still writes
/// through rustls's buffered connection, which copies every record through
/// `send(2)` and never posts a zero-copy notification.
fn zero_copy_sends(run: &mut Run, server: &Server) {
    let poller = run.files.sockets.poller().unwrap();
    if poller.tx_slot(1).is_none() {
        // No io_uring SEND_ZC on this kernel: nothing sends zero-copy.
        return;
    }
    let (notified, _) = poller.tx_notifications();
    let leaf = fixture("alpha.der");
    let http = b"http/1.1".as_slice();
    let body: Vec<u8> = (0..64 * 1024).map(|i| (i % 251) as u8).collect();
    let key_secret = run.serving_key("alpha", b"tls_serve");
    let client = client(server.port, Some("alpha.test"), &[http]);
    let key = run.take(server, &client);
    let hello = run.hello(key);
    assert_eq!(hello.error, IoError::OK);
    let accepted = run.serve(hello.value, &[&leaf], key_secret, &[http]);
    assert_eq!(accepted.error, IoError::OK);
    let sent = unsafe {
        hirsel_core_host_send_pair(
            &raw mut *run.context,
            accepted.value | 2,
            &input(&body),
            &input(b""),
            0,
            0,
            0,
            33,
        )
    };
    assert_eq!((sent.error, sent.value), (IoError::OK, body.len() as u64));
    run.release_halves(accepted.value);
    let (_, got, received) = client.peer.join().unwrap().unwrap();
    assert_eq!(got, leaf);
    assert_eq!(received, body);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while poller.tx_notifications().0 == notified {
        assert!(
            std::time::Instant::now() < deadline,
            "no SEND_ZC notification for the server's records"
        );
        run.files.sockets.poll(Some(100), |_| {}).unwrap();
    }
    unsafe {
        hirsel_rt_host::secret::hirsel_core_secret_drop(&raw mut *run.context, key_secret);
    }
}

/// Catches a server that seals its first bytes in 16 KiB records, which the
/// peer cannot open until eleven segments have crossed a slow-start window
/// (TLS-9's pacing): every record in the first 64 KiB fits one 1,400 B
/// segment, and the records after it are full size.
fn paced_records(run: &mut Run, server: &Server) {
    let leaf = fixture("alpha.der");
    let http = b"http/1.1".as_slice();
    let body: Vec<u8> = (0..128 * 1024).map(|i| (i % 251) as u8).collect();
    let total = body.len();
    let key_secret = run.serving_key("alpha", b"tls_serve");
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
    config.alpn_protocols = vec![http.to_vec()];
    let mut socket = TcpStream::connect((Ipv4Addr::LOCALHOST, server.port)).unwrap();
    let port = socket.local_addr().unwrap().port();
    // The wire sizes of the server's records after the handshake, read raw:
    // the server sends no tickets, so they are all application records.
    let peer = thread::spawn(move || {
        let name = ServerName::try_from("alpha.test").unwrap();
        let mut connection = ClientConnection::new(Arc::new(config), name).unwrap();
        while connection.is_handshaking() {
            connection.complete_io(&mut socket).unwrap();
        }
        let (mut sizes, mut plain) = (Vec::new(), 0);
        while plain < total {
            let mut header = [0u8; 5];
            socket.read_exact(&mut header).unwrap();
            let len = u16::from_be_bytes([header[3], header[4]]) as usize;
            let mut record = vec![0u8; len];
            socket.read_exact(&mut record).unwrap();
            sizes.push(5 + len);
            plain += len - 1 - 16;
        }
        sizes
    });
    let key =
        unsafe { super::accept_from_port(&raw mut *run.context, server.listener, port, 1).value };
    let hello = run.hello(key);
    assert_eq!(hello.error, IoError::OK);
    let accepted = run.serve(hello.value, &[&leaf], key_secret, &[http]);
    assert_eq!(accepted.error, IoError::OK);
    let sent = unsafe {
        hirsel_core_host_send_pair(
            &raw mut *run.context,
            accepted.value | 2,
            &input(&body),
            &input(b""),
            0,
            0,
            0,
            34,
        )
    };
    assert_eq!((sent.error, sent.value), (IoError::OK, total as u64));
    let sizes = peer.join().unwrap();
    run.release_halves(accepted.value);
    let (last, sizes) = sizes.split_last().unwrap();
    let mut plain = 0;
    for size in sizes {
        if plain < 64 * 1024 {
            assert!(
                *size <= 1400,
                "record of {size} B in the first 64 KiB: {sizes:?}"
            );
        } else {
            assert_eq!(*size, 5 + 16 * 1024 + 1 + 16, "{sizes:?}");
        }
        plain += size - 5 - 1 - 16;
    }
    assert!(plain >= 64 * 1024 && *last > 1400, "{sizes:?} then {last}");
    unsafe {
        hirsel_rt_host::secret::hirsel_core_secret_drop(&raw mut *run.context, key_secret);
    }
}

#[test]
fn tls_server_loopback_child() {
    if std::env::var_os("TLS_SERVER_LOOPBACK_CHILD").is_none() {
        return;
    }
    let mut run = Run::new();
    let server = run.serving();
    let baseline = fds();
    hello_authority(&mut run);
    handshakes(&mut run, &server);
    identity_cache_laws(&mut run, &server);
    tickets::fleet_resumption(&mut run, &server);
    zero_copy_sends(&mut run, &server);
    paced_records(&mut run, &server);
    tl21(&mut run, &server);
    client_certificates(&mut run, &server);
    presenting_client(&mut run, &server);
    presenting_hellos();
    refusals(&mut run, &server);
    release(&mut run, &server);
    assert_eq!(fds(), baseline);
    assert!(run.files.tls_hellos.is_empty());
    assert!(run.files.tls_sessions.is_empty());
    run.release(server.listener);
}
