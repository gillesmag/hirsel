use super::*;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject};
use rustls::{ClientConnection, RootCertStore, ServerConnection};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::thread;

const CA: &[u8] = include_bytes!("../../hirsel-core-rt/testdata/tls/sts-ca.pem");
const LEAF: &[u8] = include_bytes!("../../hirsel-core-rt/testdata/tls/sts.pem");
const KEY: &[u8] = include_bytes!("../../hirsel-core-rt/testdata/tls/sts.key.pem");

fn connect(profile: OwnedKex) -> rustls::ClientConfig {
    let mut roots = RootCertStore::empty();
    roots
        .add(CertificateDer::from_pem_slice(CA).unwrap())
        .unwrap();
    owned_client(profile, roots.into()).unwrap()
}

fn serve(profile: OwnedKex) -> rustls::ServerConfig {
    owned_server(
        profile,
        vec![CertificateDer::from_pem_slice(LEAF).unwrap()],
        PrivateKeyDer::from_pem_slice(KEY).unwrap(),
    )
    .unwrap()
}

#[test]
fn owned_tcp_connections_report_authenticated_negotiation() {
    for profile in [OwnedKex::Hybrid, OwnedKex::Level5] {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let mut server = serve(profile);
        server.alpn_protocols = vec![b"http/1.1".to_vec()];
        let peer = thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            let mut session = ServerConnection::new(server.into()).unwrap();
            session.complete_io(&mut socket).unwrap();
            let evidence =
                PeerEvidence::from_tls(&session, profile, PeerAuth::NoClientCertificate, None)
                    .unwrap();
            rustls::Stream::new(&mut session, &mut socket)
                .write_all(b"ok")
                .unwrap();
            evidence
        });
        let mut config = connect(profile);
        config.alpn_protocols = vec![b"http/1.1".to_vec()];
        let mut socket = TcpStream::connect(addr).unwrap();
        let mut session =
            ClientConnection::new(config.into(), "localhost".try_into().unwrap()).unwrap();
        assert!(
            PeerEvidence::from_tls(
                &session,
                profile,
                PeerAuth::PrivatePkix,
                Some("localhost".into())
            )
            .is_err()
        );
        let mut message = [0; 2];
        rustls::Stream::new(&mut session, &mut socket)
            .read_exact(&mut message)
            .unwrap();
        assert_eq!(&message, b"ok");
        let client = PeerEvidence::from_tls(
            &session,
            profile,
            PeerAuth::PrivatePkix,
            Some("localhost".into()),
        )
        .unwrap();
        let server = peer.join().unwrap();
        for proof in [&server, &client] {
            assert_eq!(proof.version, ProtocolVersion::TLSv1_3);
            assert_eq!(proof.group, Some(profile.named_group()));
            assert_eq!(proof.cipher, CipherSuite::TLS13_AES_256_GCM_SHA384);
            assert_eq!(proof.profile, TlsProfile::from(profile));
            assert_eq!(proof.alpn.as_deref(), Some(b"http/1.1".as_slice()));
            assert!(!proof.resumed && !proof.early_data);
        }
        assert_eq!(server.auth, PeerAuth::NoClientCertificate);
        assert_eq!(server.name, None);
        assert_eq!(client.auth, PeerAuth::PrivatePkix);
        assert_eq!(client.name.as_deref(), Some("localhost"));
    }
}

#[test]
fn owned_tcp_refuses_classical_peers_in_both_roles() {
    fn classical() -> Arc<CryptoProvider> {
        Arc::new(CryptoProvider {
            cipher_suites: vec![aws_lc_rs::cipher_suite::TLS13_AES_256_GCM_SHA384],
            kx_groups: vec![aws_lc_rs::kx_group::X25519, aws_lc_rs::kx_group::SECP256R1],
            ..aws_lc_rs::default_provider()
        })
    }

    for profile in [OwnedKex::Hybrid, OwnedKex::Level5] {
        for owned_server in [false, true] {
            let client = if owned_server {
                let mut roots = RootCertStore::empty();
                roots
                    .add(CertificateDer::from_pem_slice(CA).unwrap())
                    .unwrap();
                rustls::ClientConfig::builder_with_provider(classical())
                    .with_protocol_versions(&[&rustls::version::TLS13])
                    .unwrap()
                    .with_root_certificates(roots)
                    .with_no_client_auth()
            } else {
                connect(profile)
            };
            let server = if owned_server {
                serve(profile)
            } else {
                rustls::ServerConfig::builder_with_provider(classical())
                    .with_protocol_versions(&[&rustls::version::TLS13])
                    .unwrap()
                    .with_no_client_auth()
                    .with_single_cert(
                        vec![CertificateDer::from_pem_slice(LEAF).unwrap()],
                        PrivateKeyDer::from_pem_slice(KEY).unwrap(),
                    )
                    .unwrap()
            };
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let addr = listener.local_addr().unwrap();
            let accept = thread::spawn(move || {
                let (mut socket, _) = listener.accept().unwrap();
                let mut tls = ServerConnection::new(server.into()).unwrap();
                let error = tls.complete_io(&mut socket).unwrap_err();
                assert!(
                    matches!(
                        error
                            .get_ref()
                            .and_then(|e| e.downcast_ref::<rustls::Error>()),
                        Some(rustls::Error::PeerIncompatible(
                            rustls::PeerIncompatible::NoKxGroupsInCommon
                        ))
                    ),
                    "{error:?}"
                );
            });
            let mut socket = TcpStream::connect(addr).unwrap();
            let mut tls =
                ClientConnection::new(client.into(), "localhost".try_into().unwrap()).unwrap();
            let error = tls.complete_io(&mut socket).unwrap_err();
            assert!(
                matches!(
                    error
                        .get_ref()
                        .and_then(|e| e.downcast_ref::<rustls::Error>()),
                    Some(rustls::Error::AlertReceived(
                        rustls::AlertDescription::HandshakeFailure
                    ))
                ),
                "{error:?}"
            );
            accept.join().unwrap();
        }
    }
}
