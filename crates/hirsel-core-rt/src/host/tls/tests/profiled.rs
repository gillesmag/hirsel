use super::*;
use hirsel_core_net::tls::negotiation::{BRIDGE_HYBRID, BRIDGE_MLKEM1024, PUBLIC_WEB};

#[test]
fn profiled_connect_checks_the_negotiated_group_before_returning_halves() {
    let mut run = Run::new();
    for (profile, group, accept) in [
        (PUBLIC_WEB, rustls::NamedGroup::X25519, true),
        (BRIDGE_HYBRID, rustls::NamedGroup::X25519, false),
        (BRIDGE_HYBRID, rustls::NamedGroup::X25519MLKEM768, true),
        (BRIDGE_MLKEM1024, rustls::NamedGroup::X25519MLKEM768, false),
        (BRIDGE_MLKEM1024, rustls::NamedGroup::MLKEM1024, true),
    ] {
        let mut provider = rustls::crypto::aws_lc_rs::default_provider();
        provider.kx_groups = vec![match group {
            rustls::NamedGroup::X25519 => rustls::crypto::aws_lc_rs::kx_group::X25519,
            rustls::NamedGroup::MLKEM1024 => rustls::crypto::aws_lc_rs::kx_group::MLKEM1024,
            _ => rustls::crypto::aws_lc_rs::kx_group::X25519MLKEM768,
        }];
        let config = ServerConfig::builder_with_provider(provider.into())
            .with_protocol_versions(&[&rustls::version::TLS13])
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(
                vec![CertificateDer::from_pem_slice(ALPHA).unwrap()],
                PrivateKeyDer::from_pem_slice(ALPHA_KEY).unwrap(),
            )
            .unwrap();
        let (port, peer) = serve(listener(), config, |mut server| {
            server_handshake(&mut server).is_ok()
        });
        let key = run.connect(port);
        let mut receipt = 0;
        let result = unsafe {
            hirsel_core_tls_connect_v1(
                &raw mut *run.context,
                run.net,
                key,
                &input(b"alpha.test"),
                1,
                &input(CA),
                &input(b""),
                0,
                0,
                0,
                profile,
                &mut receipt,
                2,
            )
        };
        assert_eq!(peer.joined(), accept);
        if accept {
            assert_eq!(result.outcome.error, IoError::OK);
            assert_eq!(receipt as u16, 0x0304);
            assert_eq!((receipt >> 16) as u16, u16::from(group));
            assert_eq!((receipt >> 48) as u16, 2);
            if profile != PUBLIC_WEB {
                assert_eq!((receipt >> 32) as u16, 0x1302);
            }
            run.release_halves(result.outcome.value);
        } else {
            assert_ne!(result.outcome.error, IoError::OK);
            assert_eq!((result.outcome.value, receipt), (0, 0));
            assert!(run.files.tls_peer_evidence(key).is_none());
        }
    }
}

#[test]
fn profiled_connect_requires_the_granted_name_before_any_tls_bytes() {
    let mut run = Run::new();
    let socket = listener();
    let port = socket.local_addr().unwrap().port();
    let key = run.connect(port);
    let mut peer = crate::loopback::accept_local(&socket).unwrap();
    let other = run.grant(&format!(
        "Tls beta.test {port}-{port} Roots=sha256:{}",
        run.pin
    ));
    let mut receipt = 0;
    let result = unsafe {
        hirsel_core_tls_connect_v1(
            &raw mut *run.context,
            other,
            key,
            &input(b"alpha.test"),
            1,
            &input(CA),
            &input(b""),
            0,
            0,
            0,
            BRIDGE_HYBRID,
            &mut receipt,
            2,
        )
    };
    assert_error(result.outcome, DENIED);
    assert_eq!((result.outcome.value, receipt), (0, 0));
    assert_eq!(peer.read(&mut [0u8; 1]).unwrap(), 0);
}

pub(super) fn server_handshake(
    server: &mut StreamOwned<ServerConnection, TcpStream>,
) -> std::io::Result<()> {
    while server.conn.is_handshaking() {
        server.conn.complete_io(&mut server.sock)?;
    }
    Ok(())
}
