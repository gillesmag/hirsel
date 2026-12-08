//! Transport policy is chosen locally, before a peer offers any credentials.
use rustls::crypto::{CryptoProvider, aws_lc_rs};
use rustls::{CipherSuite, CommonState, HandshakeKind, NamedGroup, ProtocolVersion};
use std::io;
use std::sync::Arc;

/// Phase 0 keeps each route's existing certificate or raw-key verifier.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum OwnedKex {
    Hybrid,
    Level5,
}

impl OwnedKex {
    /// Read the provisioning choice once per endpoint. Both choices require PQ KEX.
    pub fn provisioned() -> io::Result<Self> {
        match std::env::var("HIRSEL_OWNED_TLS_KEX") {
            Err(std::env::VarError::NotPresent) => Ok(Self::Hybrid),
            Ok(value) if value == "X25519MLKEM768" => Ok(Self::Hybrid),
            Ok(value) if value == "MLKEM1024" => Ok(Self::Level5),
            _ => Err(io::Error::other(
                "HIRSEL_OWNED_TLS_KEX must be X25519MLKEM768 or MLKEM1024",
            )),
        }
    }

    pub fn provider(self) -> Arc<CryptoProvider> {
        Arc::new(CryptoProvider {
            cipher_suites: vec![aws_lc_rs::cipher_suite::TLS13_AES_256_GCM_SHA384],
            kx_groups: vec![self.provider_group()],
            ..aws_lc_rs::default_provider()
        })
    }

    pub fn provider_group(self) -> &'static dyn rustls::crypto::SupportedKxGroup {
        match self {
            Self::Hybrid => aws_lc_rs::kx_group::X25519MLKEM768,
            Self::Level5 => aws_lc_rs::kx_group::MLKEM1024,
        }
    }

    pub fn named_group(self) -> NamedGroup {
        match self {
            Self::Hybrid => NamedGroup::X25519MLKEM768,
            Self::Level5 => NamedGroup::MLKEM1024,
        }
    }
}

pub fn public_provider() -> Arc<CryptoProvider> {
    let mut provider = aws_lc_rs::default_provider();
    provider
        .kx_groups
        .sort_by_key(|group| group.name() != NamedGroup::X25519MLKEM768);
    provider
        .cipher_suites
        .sort_by_key(|suite| suite.suite() != CipherSuite::TLS13_AES_256_GCM_SHA384);
    Arc::new(provider)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u16)]
pub enum TlsProfile {
    PublicWeb1 = 0x0100,
    // These are KEX profiles with the route's existing trust anchors.
    BridgeHybrid1 = 0x0101,
    BridgeMlKem1024 = 0x0102,
}

impl TlsProfile {
    /// The high byte is the policy revision, the low byte the profile ID.
    pub fn from_wire(code: u16) -> Option<Self> {
        match code {
            0x0100 => Some(Self::PublicWeb1),
            0x0101 => Some(Self::BridgeHybrid1),
            0x0102 => Some(Self::BridgeMlKem1024),
            _ => None,
        }
    }

    pub fn owned(self) -> Option<OwnedKex> {
        match self {
            Self::PublicWeb1 => None,
            Self::BridgeHybrid1 => Some(OwnedKex::Hybrid),
            Self::BridgeMlKem1024 => Some(OwnedKex::Level5),
        }
    }

    pub fn provider(self) -> Arc<CryptoProvider> {
        self.owned()
            .map_or_else(public_provider, OwnedKex::provider)
    }

    pub fn versions(self) -> &'static [&'static rustls::SupportedProtocolVersion] {
        static TLS13: [&rustls::SupportedProtocolVersion; 1] = [&rustls::version::TLS13];
        match self {
            Self::PublicWeb1 => rustls::DEFAULT_VERSIONS,
            Self::BridgeHybrid1 | Self::BridgeMlKem1024 => &TLS13,
        }
    }
}

impl From<OwnedKex> for TlsProfile {
    fn from(kex: OwnedKex) -> Self {
        match kex {
            OwnedKex::Hybrid => Self::BridgeHybrid1,
            OwnedKex::Level5 => Self::BridgeMlKem1024,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PeerAuth {
    PublicPkix,
    PrivatePkix,
    PinnedEd25519([u8; 32]),
    // CertificateVerify proves possession. The Catalog authorizes the key at dispatch.
    PresentedEd25519([u8; 32]),
    NoClientCertificate,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PeerEvidence {
    pub profile: TlsProfile,
    pub version: ProtocolVersion,
    pub group: Option<NamedGroup>,
    pub cipher: CipherSuite,
    pub auth: PeerAuth,
    pub name: Option<String>,
    pub alpn: Option<Vec<u8>>,
    pub resumed: bool,
    pub early_data: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Validation {
    VerifiedCertificate,
    VerifiedPin,
    VerifiedKeyPossession,
    TransportOnly,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CredentialAlgorithms {
    // A raw Ed25519 key has no issuer.
    RawEd25519,
    // rustls returns the verified DER chain but does not publish the
    // verifier's selected issuer or CertificateVerify scheme here.
    VerifiedChainAlgorithmsUnobserved,
    NoPeerCertificate,
}

impl PeerEvidence {
    /// Emit the verified receipt when transport diagnostics are requested.
    pub fn trace(&self) {
        if std::env::var_os("HIRSEL_TRACE_TLS").as_deref() == Some(std::ffi::OsStr::new("1")) {
            use io::Write;
            let _ = writeln!(
                io::stderr().lock(),
                "{self:?} validation={:?} credentials={:?}",
                self.validation(),
                self.credential_algorithms()
            );
        }
    }

    pub fn validation(&self) -> Validation {
        match self.auth {
            PeerAuth::PublicPkix | PeerAuth::PrivatePkix => Validation::VerifiedCertificate,
            PeerAuth::PinnedEd25519(_) => Validation::VerifiedPin,
            PeerAuth::PresentedEd25519(_) => Validation::VerifiedKeyPossession,
            PeerAuth::NoClientCertificate => Validation::TransportOnly,
        }
    }

    pub fn credential_algorithms(&self) -> CredentialAlgorithms {
        match self.auth {
            PeerAuth::PublicPkix | PeerAuth::PrivatePkix => {
                CredentialAlgorithms::VerifiedChainAlgorithmsUnobserved
            }
            PeerAuth::PinnedEd25519(_) | PeerAuth::PresentedEd25519(_) => {
                CredentialAlgorithms::RawEd25519
            }
            PeerAuth::NoClientCertificate => CredentialAlgorithms::NoPeerCertificate,
        }
    }

    pub fn from_tls(
        session: &CommonState,
        profile: impl Into<TlsProfile>,
        auth: PeerAuth,
        name: Option<String>,
    ) -> io::Result<Self> {
        let profile = profile.into();
        if session.is_handshaking() {
            return Err(io::Error::other("TLS handshake is incomplete"));
        }
        let version = session
            .protocol_version()
            .ok_or_else(|| io::Error::other("missing TLS version"))?;
        let group = session
            .negotiated_key_exchange_group()
            .map(|group| group.name());
        let cipher = session
            .negotiated_cipher_suite()
            .ok_or_else(|| io::Error::other("missing TLS cipher suite"))?
            .suite();
        let resumed = match session.handshake_kind() {
            Some(HandshakeKind::Full | HandshakeKind::FullWithHelloRetryRequest) => false,
            Some(HandshakeKind::Resumed) => true,
            _ => return Err(io::Error::other("missing TLS handshake kind")),
        };
        if let Some(kex) = profile.owned()
            && (version != ProtocolVersion::TLSv1_3
                || group != Some(kex.named_group())
                || cipher != CipherSuite::TLS13_AES_256_GCM_SHA384
                || resumed)
        {
            return Err(io::Error::other(
                "peer did not complete the required fresh PQ handshake",
            ));
        }
        Ok(Self {
            profile,
            version,
            group,
            cipher,
            auth,
            name,
            alpn: session.alpn_protocol().map(<[u8]>::to_vec),
            resumed,
            // All Hirsel rustls builders disable early data.
            early_data: false,
        })
    }
}

pub fn owned_client(
    profile: OwnedKex,
    roots: Arc<rustls::RootCertStore>,
) -> Result<rustls::ClientConfig, rustls::Error> {
    let mut tls = rustls::ClientConfig::builder_with_provider(profile.provider())
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .with_root_certificates(roots)
        .with_no_client_auth();
    tls.resumption = rustls::client::Resumption::disabled();
    tls.enable_early_data = false;
    Ok(tls)
}

pub fn owned_server(
    profile: OwnedKex,
    certificates: Vec<rustls::pki_types::CertificateDer<'static>>,
    key: rustls::pki_types::PrivateKeyDer<'static>,
) -> Result<rustls::ServerConfig, rustls::Error> {
    let mut tls = rustls::ServerConfig::builder_with_provider(profile.provider())
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .with_no_client_auth()
        .with_single_cert(certificates, key)?;
    tls.session_storage = Arc::new(rustls::server::NoServerSessionStorage {});
    tls.send_tls13_tickets = 0;
    tls.max_early_data_size = 0;
    Ok(tls)
}

#[cfg(test)]
hirsel_guard::install!();

#[cfg(test)]
mod tests;
