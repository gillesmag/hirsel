use super::*;
use std::sync::mpsc::{self, Receiver, Sender};

/// A rustls client trusting the server CA, sending `sni` (none when `None`)
/// and offering `alpn`; it verifies the leaf for alpha.test without SNI.
pub(super) fn client(port: u16, sni: Option<&'static str>, alpn: &[&[u8]]) -> Client {
    certified_client(port, sni, alpn, None)
}

/// `client`, presenting the fixture CA's leaf and key for `certificate`.
pub(super) fn certified_client(
    port: u16,
    sni: Option<&'static str>,
    alpn: &[&[u8]],
    certificate: Option<&str>,
) -> Client {
    configured_client(
        port,
        sni,
        alpn,
        certificate,
        rustls::crypto::ring::default_provider(),
        None,
    )
}

pub(super) fn paused_client(port: u16) -> (Client, Sender<()>) {
    let (release, gate) = mpsc::channel();
    let client = configured_client(
        port,
        Some("alpha.test"),
        &[],
        Some("client-multi"),
        rustls::crypto::ring::default_provider(),
        Some(gate),
    );
    (client, release)
}

fn configured_client(
    port: u16,
    sni: Option<&'static str>,
    alpn: &[&[u8]],
    certificate: Option<&str>,
    provider: rustls::crypto::CryptoProvider,
    gate: Option<Receiver<()>>,
) -> Client {
    let mut roots = RootCertStore::empty();
    roots
        .add(CertificateDer::from_pem_slice(&fixture("ca.pem")).unwrap())
        .unwrap();
    let config = ClientConfig::builder_with_provider(Arc::new(provider))
        .with_protocol_versions(&[&rustls::version::TLS13])
        .unwrap()
        .with_root_certificates(roots);
    let mut config = match certificate {
        None => config.with_no_client_auth(),
        Some(name) => config
            .with_client_auth_cert(
                vec![CertificateDer::from(fixture(&format!("{name}.der")))],
                PrivateKeyDer::Pkcs8(
                    if name.starts_with("client-") {
                        fixture("beta.p8")
                    } else {
                        fixture(&format!("{name}.p8"))
                    }
                    .into(),
                ),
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
        if let Some(gate) = gate {
            while stream.conn.wants_write() {
                stream.conn.write_tls(&mut stream.sock).unwrap();
            }
            gate.recv().unwrap();
        }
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

#[test]
fn profiled_accept_binds_the_listener_policy_to_the_completed_session() {
    use hirsel_core_net::tls::negotiation::{BRIDGE_HYBRID, PUBLIC_WEB};
    use rustls::crypto::aws_lc_rs::{default_provider, kx_group};
    let mut run = Run::new();
    let server = run.serving();
    let secret = run.serving_key("alpha", b"tls_serve");
    let leaf = fixture("alpha.der");
    for (profile, group, accept) in [
        (PUBLIC_WEB, kx_group::X25519, true),
        (BRIDGE_HYBRID, kx_group::X25519, false),
        (BRIDGE_HYBRID, kx_group::X25519MLKEM768, true),
    ] {
        let mut provider = default_provider();
        provider.kx_groups = vec![group];
        let client = configured_client(server.port, Some("alpha.test"), &[], None, provider, None);
        let key = run.take(&server, &client);
        let hello = run.hello(key);
        assert_eq!(hello.error, IoError::OK);
        let mut receipt = 0;
        let result = unsafe {
            hirsel_core_tls_accept_v1(
                &raw mut *run.context,
                hello.value,
                &list(&[input(&leaf)]),
                secret,
                &list(&[]),
                0,
                0,
                0,
                profile,
                &mut receipt,
                21,
            )
        };
        if accept {
            assert_eq!(result.error, IoError::OK);
            assert_eq!(receipt as u16, 0x0304);
            assert_eq!((receipt >> 16) as u16, u16::from(group.name()));
            assert_eq!(receipt >> 48, 3);
            run.release_halves(result.value);
            assert_eq!(client.peer.joined().unwrap().1, leaf);
        } else {
            assert_ne!(result.error, IoError::OK);
            assert_eq!((result.value, receipt), (0, 0));
            assert!(client.peer.joined().is_err());
        }
    }
    run.release(server.listener);
}
