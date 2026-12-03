use super::*;

fn identity() -> Identity {
    let key =
        ring::signature::Ed25519KeyPair::generate_pkcs8(&ring::rand::SystemRandom::new()).unwrap();
    Identity::from_pkcs8(key.as_ref().to_vec()).unwrap()
}

async fn handshake(
    server: quinn::ServerConfig,
    client: quinn::ClientConfig,
) -> (
    Result<quinn::Connection, quinn::ConnectionError>,
    Result<quinn::Connection, quinn::ConnectionError>,
    quinn::Endpoint,
    quinn::Endpoint,
) {
    let listener = quinn::Endpoint::server(server, "127.0.0.1:0".parse().unwrap()).unwrap();
    let endpoint = quinn::Endpoint::client("127.0.0.1:0".parse().unwrap()).unwrap();
    let dial = endpoint
        .connect_with(client, listener.local_addr().unwrap(), "operator.hirsel")
        .unwrap();
    let (dial, accept) = tokio::join!(dial, async { listener.accept().await.unwrap().await });
    (dial, accept, endpoint, listener)
}

fn assert_no_group(
    dial: Result<quinn::Connection, quinn::ConnectionError>,
    accept: Result<quinn::Connection, quinn::ConnectionError>,
) {
    assert!(
        dial.is_err() && accept.is_err(),
        "classical-only operator connected"
    );
    assert!(
        matches!(accept.unwrap_err(), quinn::ConnectionError::TransportError(ref e) if e.reason.contains("NoKxGroupsInCommon")),
        "server must refuse the group"
    );
}

#[tokio::test]
async fn operator_observes_group_after_mutual_authentication() {
    let host = identity();
    let operator = identity();
    for profile in [OwnedKex::Hybrid, OwnedKex::Level5] {
        let (dial, accept, _client, _server) = handshake(
            server(&host, profile).unwrap(),
            client(host.public_key, &operator, profile).unwrap(),
        )
        .await;
        for (conn, auth) in [
            (dial.unwrap(), PeerAuth::PinnedEd25519(host.public_key)),
            (
                accept.unwrap(),
                PeerAuth::PresentedEd25519(operator.public_key),
            ),
        ] {
            let proof = peer(&conn, profile).unwrap();
            assert_eq!(proof.profile, hirsel_tls::TlsProfile::from(profile));
            assert_eq!(proof.group, Some(profile.named_group()));
            assert_eq!(proof.auth, auth);
            assert_eq!(proof.version, rustls::ProtocolVersion::TLSv1_3);
            assert_eq!(proof.cipher, rustls::CipherSuite::TLS13_AES_256_GCM_SHA384);
            assert_eq!(proof.alpn.as_deref(), Some(ALPN));
            assert!(!proof.resumed && !proof.early_data);
        }
    }
}

#[tokio::test]
async fn operator_refuses_classical_only_client() {
    let host = identity();
    let operator = identity();
    let mut classical = rustls::ClientConfig::builder_with_provider(
        rustls::crypto::ring::default_provider().into(),
    )
    .with_protocol_versions(&[&rustls::version::TLS13])
    .unwrap()
    .dangerous()
    .with_custom_certificate_verifier(Arc::new(Pin(host.public_key)))
    .with_client_cert_resolver(Arc::new(AlwaysResolvesClientRawPublicKeys::new(
        operator.signer.clone(),
    )));
    classical.alpn_protocols = vec![ALPN.to_vec()];
    let crypto = quinn::crypto::rustls::QuicClientConfig::try_from(classical).unwrap();
    let (dial, accept, _, _) = handshake(
        server(&host, OwnedKex::Hybrid).unwrap(),
        quinn::ClientConfig::new(Arc::new(crypto)),
    )
    .await;
    assert_no_group(dial, accept);
}

#[tokio::test]
async fn operator_refuses_classical_only_server() {
    let host = identity();
    let operator = identity();
    let mut classical = rustls::ServerConfig::builder_with_provider(
        rustls::crypto::ring::default_provider().into(),
    )
    .with_protocol_versions(&[&rustls::version::TLS13])
    .unwrap()
    .with_client_cert_verifier(Arc::new(Peer))
    .with_cert_resolver(Arc::new(AlwaysResolvesServerRawPublicKeys::new(
        host.signer.clone(),
    )));
    classical.alpn_protocols = vec![ALPN.to_vec()];
    let crypto = quinn::crypto::rustls::QuicServerConfig::try_from(classical).unwrap();
    let (dial, accept, _, _) = handshake(
        quinn::ServerConfig::with_crypto(Arc::new(crypto)),
        client(host.public_key, &operator, OwnedKex::Hybrid).unwrap(),
    )
    .await;
    assert_no_group(dial, accept);
}
