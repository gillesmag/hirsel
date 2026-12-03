use hirsel_tls::{OwnedKex, PeerAuth, PeerEvidence};
use rustls::client::AlwaysResolvesClientRawPublicKeys;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::pki_types::{
    CertificateDer, PrivatePkcs8KeyDer, ServerName, SubjectPublicKeyInfoDer, UnixTime,
};
use rustls::server::AlwaysResolvesServerRawPublicKeys;
use rustls::server::danger::{ClientCertVerified, ClientCertVerifier};
use rustls::{DigitallySignedStruct, DistinguishedName, Error, SignatureScheme};
use std::io;
use std::sync::Arc;

const ALPN: &[u8] = b"hirsel-operator/1";
const ED25519_SPKI: &[u8] = b"\x30\x2a\x30\x05\x06\x03\x2b\x65\x70\x03\x21\x00";

pub(crate) struct Identity {
    pub(crate) public_key: [u8; 32],
    signer: Arc<rustls::sign::CertifiedKey>,
}

pub(crate) fn point(bytes: [u8; 32]) -> bool {
    use curve25519_dalek::edwards::CompressedEdwardsY;
    CompressedEdwardsY(bytes).decompress().is_some_and(|p| {
        p.is_torsion_free() && !p.is_small_order() && p.compress().to_bytes() == bytes
    })
}

fn raw_key(spki: &[u8]) -> Result<[u8; 32], Error> {
    let key = spki
        .strip_prefix(ED25519_SPKI)
        .and_then(|b| <[u8; 32]>::try_from(b).ok());
    key.filter(|key| point(*key)).ok_or_else(bad_key)
}

fn bad_key() -> Error {
    Error::InvalidCertificate(rustls::CertificateError::BadEncoding)
}

impl Identity {
    pub(crate) fn sign_pairing(&self, message: &[u8]) -> io::Result<Vec<u8>> {
        self.signer
            .key
            .choose_scheme(&[SignatureScheme::ED25519])
            .ok_or_else(|| io::Error::other("missing Ed25519 pairing signer"))?
            .sign(message)
            .map_err(io::Error::other)
    }

    pub(crate) fn from_pkcs8(material: Vec<u8>) -> io::Result<Self> {
        let key = rustls::crypto::aws_lc_rs::sign::any_supported_type(
            &PrivatePkcs8KeyDer::from(material).into(),
        )
        .map_err(io::Error::other)?;
        let spki = key
            .public_key()
            .ok_or_else(|| io::Error::other("missing signing public key"))?;
        let public_key = raw_key(spki.as_ref()).map_err(io::Error::other)?;
        let signer = Arc::new(rustls::sign::CertifiedKey::new(
            vec![CertificateDer::from(spki.as_ref().to_vec())],
            key,
        ));
        Ok(Self { public_key, signer })
    }
}

fn signature(
    message: &[u8],
    cert: &CertificateDer<'_>,
    signed: &DigitallySignedStruct,
) -> Result<HandshakeSignatureValid, Error> {
    if signed.scheme != SignatureScheme::ED25519 {
        return Err(bad_key());
    }
    rustls::crypto::verify_tls13_signature_with_raw_key(
        message,
        &SubjectPublicKeyInfoDer::from(cert.as_ref()),
        signed,
        &rustls::crypto::aws_lc_rs::default_provider().signature_verification_algorithms,
    )
}

#[derive(Debug)]
struct Peer;

impl ClientCertVerifier for Peer {
    fn root_hint_subjects(&self) -> &[DistinguishedName] {
        &[]
    }
    fn requires_raw_public_keys(&self) -> bool {
        true
    }
    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        vec![SignatureScheme::ED25519]
    }
    fn verify_client_cert(
        &self,
        cert: &CertificateDer<'_>,
        chain: &[CertificateDer<'_>],
        _: UnixTime,
    ) -> Result<ClientCertVerified, Error> {
        if !chain.is_empty() {
            return Err(bad_key());
        }
        raw_key(cert.as_ref())?;
        // CertificateVerify proves possession. Catalog authorizes the resulting key at dispatch.
        Ok(ClientCertVerified::assertion())
    }
    fn verify_tls12_signature(
        &self,
        _: &[u8],
        _: &CertificateDer<'_>,
        _: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        Err(bad_key())
    }
    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        signed: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        signature(message, cert, signed)
    }
}

#[derive(Debug)]
struct Pin([u8; 32]);

impl ServerCertVerifier for Pin {
    fn requires_raw_public_keys(&self) -> bool {
        true
    }
    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        vec![SignatureScheme::ED25519]
    }
    fn verify_server_cert(
        &self,
        cert: &CertificateDer<'_>,
        chain: &[CertificateDer<'_>],
        _: &ServerName<'_>,
        _: &[u8],
        _: UnixTime,
    ) -> Result<ServerCertVerified, Error> {
        if !chain.is_empty() || raw_key(cert.as_ref())? != self.0 {
            return Err(Error::InvalidCertificate(
                rustls::CertificateError::UnknownIssuer,
            ));
        }
        Ok(ServerCertVerified::assertion())
    }
    fn verify_tls12_signature(
        &self,
        _: &[u8],
        _: &CertificateDer<'_>,
        _: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        Err(bad_key())
    }
    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        signed: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        signature(message, cert, signed)
    }
}

fn transport(streams: u32) -> Arc<quinn::TransportConfig> {
    let mut limits = quinn::TransportConfig::default();
    limits
        .max_concurrent_bidi_streams(streams.into())
        .max_concurrent_uni_streams(0u32.into())
        .datagram_receive_buffer_size(None);
    Arc::new(limits)
}

fn initial() -> rustls::quic::Suite {
    rustls::crypto::aws_lc_rs::cipher_suite::TLS13_AES_128_GCM_SHA256
        .tls13()
        .unwrap()
        .quic_suite()
        .unwrap()
}

pub(crate) fn client(
    pin: [u8; 32],
    identity: &Identity,
    profile: OwnedKex,
) -> io::Result<quinn::ClientConfig> {
    let mut tls = rustls::ClientConfig::builder_with_provider(profile.provider())
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(io::Error::other)?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(Pin(pin)))
        .with_client_cert_resolver(Arc::new(AlwaysResolvesClientRawPublicKeys::new(
            identity.signer.clone(),
        )));
    tls.alpn_protocols = vec![ALPN.to_vec()];
    tls.enable_early_data = false;
    tls.resumption = rustls::client::Resumption::disabled();
    let crypto = quinn::crypto::rustls::QuicClientConfig::with_initial(Arc::new(tls), initial())
        .map_err(io::Error::other)?;
    let mut config = quinn::ClientConfig::new(Arc::new(crypto));
    let mut limits = transport(0);
    Arc::get_mut(&mut limits)
        .unwrap()
        .keep_alive_interval(Some(std::time::Duration::from_secs(10)));
    config.transport_config(limits);
    Ok(config)
}

pub(crate) fn server(identity: &Identity, profile: OwnedKex) -> io::Result<quinn::ServerConfig> {
    let mut tls = rustls::ServerConfig::builder_with_provider(profile.provider())
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(io::Error::other)?
        .with_client_cert_verifier(Arc::new(Peer))
        .with_cert_resolver(Arc::new(AlwaysResolvesServerRawPublicKeys::new(
            identity.signer.clone(),
        )));
    tls.alpn_protocols = vec![ALPN.to_vec()];
    tls.session_storage = Arc::new(rustls::server::NoServerSessionStorage {});
    tls.max_early_data_size = 0;
    tls.send_tls13_tickets = 0;
    let crypto = quinn::crypto::rustls::QuicServerConfig::with_initial(Arc::new(tls), initial())
        .map_err(io::Error::other)?;
    let mut config = quinn::ServerConfig::with_crypto(Arc::new(crypto));
    config.transport_config(transport(1));
    Ok(config)
}

fn peer_key(conn: &quinn::Connection) -> io::Result<[u8; 32]> {
    let keys = conn
        .peer_identity()
        .and_then(|identified| identified.downcast::<Vec<CertificateDer<'static>>>().ok());
    match keys.as_deref().map(Vec::as_slice) {
        Some([spki]) => raw_key(spki.as_ref()).map_err(io::Error::other),
        _ => Err(io::Error::other("missing authenticated operator key")),
    }
}

/// Call after Connecting resolves, so CertificateVerify and Finished have succeeded.
pub(crate) fn peer(conn: &quinn::Connection, profile: OwnedKex) -> io::Result<PeerEvidence> {
    let handshake = conn
        .handshake_data()
        .and_then(|data| {
            data.downcast::<quinn_proto::crypto::rustls::HandshakeData>()
                .ok()
        })
        .ok_or_else(|| io::Error::other("missing verified operator handshake"))?;
    let group = handshake.negotiated_key_exchange_group;
    if group != profile.named_group() || handshake.protocol.as_deref() != Some(ALPN) {
        return Err(io::Error::other(
            "operator handshake does not match the transport profile",
        ));
    }
    let key = peer_key(conn)?;
    let (auth, name) = match conn.side() {
        quinn::Side::Client => (PeerAuth::PinnedEd25519(key), Some("operator.hirsel".into())),
        quinn::Side::Server => (PeerAuth::PresentedEd25519(key), None),
    };
    // Quinn exposes the negotiated group and ALPN. A completed full handshake with
    // either of these configs has exactly one possible version and 1-RTT suite.
    let evidence = PeerEvidence {
        profile: profile.into(),
        auth,
        name,
        group: Some(group),
        version: rustls::ProtocolVersion::TLSv1_3,
        cipher: rustls::CipherSuite::TLS13_AES_256_GCM_SHA384,
        alpn: handshake.protocol,
        resumed: false,
        early_data: false,
    };
    evidence.trace();
    Ok(evidence)
}

#[cfg(test)]
mod tests;
