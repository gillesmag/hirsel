//! TLS-9 server handshakes in the OS provider: rustls's `Acceptor` reads the
//! ClientHello, which rustls's unbuffered server connection replays under a
//! TLS 1.3-only configuration with no session state; the private key is
//! parsed in place by ring behind the provider's own `SigningKey`, and
//! application records are the provider's (`records::Records`).
use super::*;
use crate::tls_server::VerifiedClient;
use hirsel_core_net::key_wrap::{self, TlsVerifyRole};
use hirsel_core_net::tls::ClientIdentity;
use rustls::{
    CertificateError, DigitallySignedStruct, DistinguishedName, Error, RootCertStore, ServerConfig,
    SignatureAlgorithm, SignatureScheme,
    client::danger::HandshakeSignatureValid,
    pki_types::{CertificateDer, SubjectPublicKeyInfoDer, UnixTime, alg_id},
    server::{
        Accepted, AcceptedAlert, ClientHello, NoServerSessionStorage, ResolvesServerCert,
        ServerConnectionData, UnbufferedServerConnection, WebPkiClientVerifier,
        danger::{ClientCertVerified, ClientCertVerifier},
    },
    sign::{CertifiedKey, Signer, SigningKey, public_key_to_spki},
    unbuffered::{ConnectionState, EncodeError, InsufficientSizeError},
};
use std::fmt;
use std::sync::{OnceLock, Weak};

/// A fatal `internal_error` alert record (RFC 8446 §6), sent in plaintext
/// before any ServerHello: a refusal before issue and `Tls(Key)`.
pub(crate) const INTERNAL_ERROR: [u8; 7] = [0x15, 0x03, 0x03, 0x00, 0x02, 0x02, 80];
/// A fatal `unrecognized_name` alert record: a dropped `Hello` (RFC 6066 §3).
pub(crate) const UNRECOGNIZED_NAME: [u8; 7] = [0x15, 0x03, 0x03, 0x00, 0x02, 0x02, 112];

/// One nonblocking attempt to send a plaintext alert record.
pub(crate) fn send_alert(fd: i32, record: &[u8; 7]) {
    // SAFETY: a borrowed live socket descriptor and a 7-byte buffer.
    unsafe {
        libc::send(
            fd,
            record.as_ptr().cast(),
            record.len(),
            libc::MSG_DONTWAIT | libc::MSG_NOSIGNAL,
        );
    }
}

/// The ClientHello's server name, normalised as TLS-1 normalises a name.
/// rustls lowercases a DNS name and reports none for an IP literal. Written
/// into `out`, with its length; `None` for a name longer than 253 bytes.
pub(crate) fn server_name(accepted: &Accepted, out: &mut [u8; 253]) -> Option<usize> {
    let hello: ClientHello<'_> = accepted.client_hello();
    let name = hello.server_name().unwrap_or_default().as_bytes();
    let name = name.strip_suffix(b".").unwrap_or(name);
    out.get_mut(..name.len())?.copy_from_slice(name);
    Some(name.len())
}

/// The ClientHello's ALPN offers in wire form (RFC 7301 §3.1), in the
/// client's order; empty without the extension. rustls has already refused
/// an extension that does not tile into nonempty names.
pub(crate) fn alpn_offers(accepted: &Accepted, out: &mut Vec<u8>) {
    for name in accepted.client_hello().alpn().into_iter().flatten() {
        out.push(name.len() as u8);
        out.extend_from_slice(name);
    }
}

/// Read until the ClientHello is complete: `Ok(None)` waits for more bytes.
/// Every byte read stays in `read`, which `start` replays into the server
/// connection; rustls bounds the ClientHello, and so `read`.
pub(crate) fn read_hello(
    acceptor: &mut rustls::server::Acceptor,
    read: &mut Vec<u8>,
    fd: i32,
) -> Result<Option<Accepted>, Outcome> {
    let socket = &mut SocketIo(fd);
    let mut chunk = [0; 4096];
    loop {
        let n = match socket.read(&mut chunk) {
            Ok(0) => return Err(tls_failure(5, 0)),
            Ok(n) => n,
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => return Ok(None),
            Err(error) => return Err(io_failure(error)),
        };
        read.extend_from_slice(&chunk[..n]);
        let mut fresh = &chunk[..n];
        while !fresh.is_empty() {
            // rustls's own read refusals: an oversized or malformed record.
            if acceptor.read_tls(&mut fresh).is_err() {
                return Err(tls_failure(4, 0));
            }
            match acceptor.accept() {
                Ok(Some(accepted)) => return Ok(Some(accepted)),
                Ok(None) => {}
                Err((error, alert)) => {
                    write_alert(fd, alert);
                    return Err(server_error(error));
                }
            }
        }
    }
}

/// A server-side rustls failure as a `TlsFailure`. A client certificate's
/// failure is `Certificate(_)` (TLS-9): the client verifier reports a failed
/// selection or rule check as `ApplicationVerificationFailure`,
/// which rustls answers with `access_denied`.
pub(crate) fn server_error(error: Error) -> Outcome {
    match error {
        Error::AlertReceived(alert) => tls_failure(4, u8::from(alert)),
        Error::NoApplicationProtocol => tls_failure(4, 120),
        Error::NoCertificatesPresented => tls_failure(0, 5),
        Error::InvalidCertificate(error) => tls_failure(
            0,
            match error {
                CertificateError::UnknownIssuer => 0,
                CertificateError::ApplicationVerificationFailure => 1,
                CertificateError::Expired | CertificateError::ExpiredContext { .. } => 2,
                CertificateError::NotValidYet | CertificateError::NotValidYetContext { .. } => 3,
                _ => 4,
            },
        ),
        _ => tls_failure(4, 0),
    }
}

/// `tls.accept_verified`'s client check (TLS-9): the pinned roots and the
/// `TlsClient` rules of the run's `Net` that hold the socket's local port and
/// the roots' digest, of which one must cover the client's name.
#[derive(Debug)]
pub(crate) struct ClientCheck {
    pub(crate) roots: Arc<RootCertStore>,
    pub(crate) rules: Vec<hirsel_core_net::TlsRule>,
    /// The socket's local port and the roots' pin, which every rule holds.
    pub(crate) port: u16,
    pub(crate) pin: hirsel_core_net::TlsTrust,
    pub(crate) identity: ClientIdentity,
}

impl ClientCheck {
    pub(crate) fn permits(&self, name: &Name) -> bool {
        self.rules
            .iter()
            .any(|rule| rule.permits(name, self.port, self.pin))
    }
}

/// Mandatory client authentication over webpki's chain, validity and
/// `id-kp-clientAuth` checks, then the name and coverage checks. It names
/// no authority in its CertificateRequest.
#[derive(Debug)]
struct ClientVerifier {
    chain: Arc<dyn ClientCertVerifier>,
    check: ClientCheck,
    // The handshake owns the proof. The verifier fills it synchronously.
    proof: Weak<OnceLock<VerifiedClient>>,
}

impl ClientCertVerifier for ClientVerifier {
    fn client_auth_mandatory(&self) -> bool {
        true
    }

    fn root_hint_subjects(&self) -> &[DistinguishedName] {
        &[]
    }

    fn verify_client_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        now: UnixTime,
    ) -> Result<ClientCertVerified, Error> {
        self.chain
            .verify_client_cert(end_entity, intermediates, now)?;
        let denied = Error::InvalidCertificate(CertificateError::ApplicationVerificationFailure);
        let name = client_name(end_entity.as_ref(), &self.check.identity)?
            .filter(|name| self.check.permits(name))
            .ok_or(denied)?;
        let proof = self.proof.upgrade().ok_or(Error::HandshakeNotComplete)?;
        #[expect(clippy::unwrap_used, reason = "a SHA-256 digest is 32 bytes")]
        let leaf_sha256 = sha256(end_entity.as_ref()).as_ref().try_into().unwrap();
        proof
            .set(VerifiedClient { name, leaf_sha256 })
            .map_err(|_| Error::HandshakeNotComplete)?;
        Ok(ClientCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        self.chain.verify_tls12_signature(message, cert, dss)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        self.chain.verify_tls13_signature(message, cert, dss)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.chain.supported_verify_schemes()
    }
}

/// The leaf's SAN sequence, if present. WebPKI has already checked the certificate.
fn client_sans(leaf: &[u8]) -> Option<Option<&[u8]>> {
    const SAN: &[u8] = b"\x55\x1d\x11";
    let (0x30, _, certificate, []) = der_element(leaf)? else {
        return None;
    };
    let (0x30, _, mut tbs, _) = der_element(certificate)? else {
        return None;
    };
    if tbs.first() == Some(&0xa0) {
        tbs = der_element(tbs)?.3;
    }
    // serialNumber, signature, issuer, validity, subject, subjectPublicKeyInfo
    for _ in 0..6 {
        tbs = der_element(tbs)?.3;
    }
    let extensions = loop {
        if tbs.is_empty() {
            return Some(None);
        }
        let (tag, _, contents, rest) = der_element(tbs)?;
        match tag {
            0x81 | 0x82 => tbs = rest,
            0xa3 if rest.is_empty() => break contents,
            _ => return None,
        }
    };
    let (0x30, _, mut extensions, []) = der_element(extensions)? else {
        return None;
    };
    while !extensions.is_empty() {
        let (0x30, _, extension, rest) = der_element(extensions)? else {
            return None;
        };
        extensions = rest;
        let (0x06, _, oid, mut value) = der_element(extension)? else {
            return None;
        };
        if oid != SAN {
            continue;
        }
        if value.first() == Some(&0x01) {
            value = der_element(value)?.3;
        }
        let (0x04, _, value, []) = der_element(value)? else {
            return None;
        };
        let (0x30, _, names, []) = der_element(value)? else {
            return None;
        };
        return (!names.is_empty()).then_some(Some(names));
    }
    Some(None)
}

/// Scan to the end even after a match or ambiguity. A malformed SAN makes
/// the certificate unusable, and a wildcard is never the bound identity.
fn client_name(leaf: &[u8], identity: &ClientIdentity) -> Result<Option<Name>, Error> {
    let select = || {
        let mut names = client_sans(leaf)?.unwrap_or_default();
        let mut selected = None;
        let mut matches = 0;
        while !names.is_empty() {
            let (tag, _, name, rest) = der_element(names)?;
            names = rest;
            let name = match tag {
                0x82 => {
                    let name = std::str::from_utf8(name).ok()?;
                    if let Some(suffix) = name.strip_prefix("*.") {
                        let Name::Dns(_) = Name::parse(suffix)? else {
                            return None;
                        };
                        None
                    } else {
                        match Name::parse(name)? {
                            dns @ Name::Dns(_) => Some(dns),
                            // A textual address in a dNSName is never an iPAddress.
                            Name::Ip(_) => None,
                        }
                    }
                }
                0x87 => Some(Name::Ip(match <[u8; 4]>::try_from(name) {
                    Ok(v4) => std::net::IpAddr::from(v4),
                    Err(_) => std::net::IpAddr::from(<[u8; 16]>::try_from(name).ok()?),
                })),
                0x81 | 0x86 if name.is_ascii() => continue,
                0xa0 | 0xa3 | 0xa4 | 0xa5 | 0x88 => continue,
                _ => return None,
            };
            let matched = match identity {
                ClientIdentity::SingleSan => true,
                ClientIdentity::Expected(expected) => name.as_ref() == Some(expected),
            };
            if matched {
                matches += 1;
                if matches == 1 {
                    selected = name;
                }
            }
        }
        Some(selected.filter(|_| matches == 1))
    };
    select().ok_or(Error::InvalidCertificate(CertificateError::BadEncoding))
}

/// Best effort, nonblocking: whatever alert rustls queued.
pub(crate) fn write_alert(fd: i32, mut alert: AcceptedAlert) {
    let _ = alert.write_all(&mut SocketIo(fd));
}

/// Why a key did not load. A host randomness failure is not a key verdict.
pub(crate) enum KeyLoad {
    Invalid,
    Random(&'static str),
}

enum Pair {
    Ed25519(ring::signature::Ed25519KeyPair),
    P256(hirsel_core_net::p256_key::HostSigner),
    Rsa(ring::signature::RsaKeyPair),
}

/// `secret.sign`'s three kinds, read from the document's algorithm
/// identifier. ring's loaders borrow the document and never copy it; any
/// other algorithm, P-384 among them, is no key of ours.
pub(crate) struct TlsSigningKey {
    pair: Arc<Pair>,
    spki: SubjectPublicKeyInfoDer<'static>,
    role: TlsVerifyRole,
}

const ED25519_OID: &[u8] = b"\x2b\x65\x70";
const EC_OID: &[u8] = b"\x2a\x86\x48\xce\x3d\x02\x01";
const RSA_OID: &[u8] = b"\x2a\x86\x48\x86\xf7\x0d\x01\x01\x01";

fn pkcs8_algorithm(document: &[u8]) -> Option<&[u8]> {
    let (info, _) = der_field(document, 0x30)?;
    let (_, rest) = der_field(info, 0x02)?;
    let (algorithm, _) = der_field(rest, 0x30)?;
    let (oid, _) = der_field(algorithm, 0x06)?;
    Some(oid)
}

impl TlsSigningKey {
    pub(crate) fn load(document: &[u8], role: TlsVerifyRole) -> Result<Self, KeyLoad> {
        use ring::signature::{self, KeyPair};
        let (pair, spki) = match pkcs8_algorithm(document).ok_or(KeyLoad::Invalid)? {
            ED25519_OID => {
                let pair = signature::Ed25519KeyPair::from_pkcs8_maybe_unchecked(document)
                    .map_err(|_| KeyLoad::Invalid)?;
                let spki = public_key_to_spki(&alg_id::ED25519, pair.public_key());
                (Pair::Ed25519(pair), spki)
            }
            EC_OID => {
                let pair =
                    hirsel_core_net::p256_key::HostSigner::load(document).map_err(|error| {
                        match error {
                            hirsel_core_net::key_wrap::KeyFailure::Provider(_) => {
                                KeyLoad::Random("tls.accept: P-256 key loading: RNG failed")
                            }
                            _ => KeyLoad::Invalid,
                        }
                    })?;
                let spki = public_key_to_spki(&alg_id::ECDSA_P256, pair.public_key());
                (Pair::P256(pair), spki)
            }
            RSA_OID => {
                // ring refuses a modulus outside 2048 to 4096 bits.
                let pair =
                    signature::RsaKeyPair::from_pkcs8(document).map_err(|_| KeyLoad::Invalid)?;
                let spki = public_key_to_spki(&alg_id::RSA_ENCRYPTION, pair.public_key());
                (Pair::Rsa(pair), spki)
            }
            _ => return Err(KeyLoad::Invalid),
        };
        Ok(Self {
            pair: Arc::new(pair),
            spki,
            role,
        })
    }
}

impl fmt::Debug for TlsSigningKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("TlsSigningKey")
    }
}

/// TLS 1.3 schemes only (RFC 8446 §4.2.3): RSA signs with PSS.
const RSA_SCHEMES: [SignatureScheme; 3] = [
    SignatureScheme::RSA_PSS_SHA512,
    SignatureScheme::RSA_PSS_SHA384,
    SignatureScheme::RSA_PSS_SHA256,
];

impl SigningKey for TlsSigningKey {
    fn choose_scheme(&self, offered: &[SignatureScheme]) -> Option<Box<dyn Signer>> {
        let scheme = match &*self.pair {
            Pair::Ed25519(_) => Some(SignatureScheme::ED25519),
            Pair::P256(_) => Some(SignatureScheme::ECDSA_NISTP256_SHA256),
            Pair::Rsa(_) => RSA_SCHEMES.into_iter().find(|s| offered.contains(s)),
        }
        .filter(|scheme| offered.contains(scheme))?;
        Some(Box::new(CertificateSigner {
            pair: self.pair.clone(),
            scheme,
            role: self.role,
        }))
    }

    fn public_key(&self) -> Option<SubjectPublicKeyInfoDer<'_>> {
        Some(self.spki.clone())
    }

    fn algorithm(&self) -> SignatureAlgorithm {
        match &*self.pair {
            Pair::Ed25519(_) => SignatureAlgorithm::ED25519,
            Pair::P256(_) => SignatureAlgorithm::ECDSA,
            Pair::Rsa(_) => SignatureAlgorithm::RSA,
        }
    }
}

struct CertificateSigner {
    pair: Arc<Pair>,
    scheme: SignatureScheme,
    role: TlsVerifyRole,
}

impl fmt::Debug for CertificateSigner {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("CertificateSigner")
    }
}

impl Signer for CertificateSigner {
    fn sign(&self, message: &[u8]) -> Result<Vec<u8>, Error> {
        use ring::signature;
        if self.role.transcript_hash(message).is_none() {
            return Err(Error::General(
                "TLS: invalid CertificateVerify content".into(),
            ));
        }
        // Signing fails only when host randomness does: terminal (TLS-8).
        Ok(match &*self.pair {
            Pair::Ed25519(pair) => pair.sign(message).as_ref().to_vec(),
            Pair::P256(pair) => match pair.sign(message) {
                Ok(fixed) => key_wrap::p256_fixed_to_der(&fixed),
                Err(_) => hirsel_rt_kernel::run_stop::raise(
                    hirsel_rt_kernel::run_stop::Stop::from_static(
                        b"tls.accept: P-256 signing: RNG failed",
                    ),
                ),
            },
            Pair::Rsa(pair) => {
                let random = ring::rand::SystemRandom::new();
                let padding: &'static dyn signature::RsaEncoding = match self.scheme {
                    SignatureScheme::RSA_PSS_SHA512 => &signature::RSA_PSS_SHA512,
                    SignatureScheme::RSA_PSS_SHA384 => &signature::RSA_PSS_SHA384,
                    _ => &signature::RSA_PSS_SHA256,
                };
                let mut out = vec![0; pair.public().modulus_len()];
                if pair.sign(padding, &random, message, &mut out).is_err() {
                    hirsel_rt_kernel::run_stop::raise(
                        hirsel_rt_kernel::run_stop::Stop::from_static(
                            b"tls.accept: RSA signing: RNG failed",
                        ),
                    );
                }
                out
            }
        })
    }

    fn scheme(&self) -> SignatureScheme {
        self.scheme
    }
}

/// Resolves a cached `CertifiedKey` through a weak reference so releasing a
/// designation drops the parsed key immediately even if an established
/// connection still holds `Arc<ServerConfig>` (TLS-9).
#[derive(Debug)]
pub(crate) struct CachedCert(std::sync::Weak<CertifiedKey>);

impl ResolvesServerCert for CachedCert {
    fn resolve(&self, _: ClientHello<'_>) -> Option<Arc<CertifiedKey>> {
        self.0.upgrade()
    }
}

static PROVIDER: std::sync::OnceLock<Arc<rustls::crypto::CryptoProvider>> =
    std::sync::OnceLock::new();

fn provider() -> Arc<rustls::crypto::CryptoProvider> {
    PROVIDER
        .get_or_init(|| hirsel_tls::public_provider())
        .clone()
}

/// The chain and key `accept` was given, with the key checked against the
/// leaf before any ServerHello: `None` is `Tls(Key)`. The leaf is read only as
/// far as its SubjectPublicKeyInfo. rustls's `keys_match` parses it with
/// webpki, which refuses an unknown critical extension, and RFC 8737 §3's
/// challenge certificate carries the critical acmeIdentifier. Judging the leaf
/// is the client's job (TLS-9).
pub(crate) fn certified(
    chain: Vec<CertificateDer<'static>>,
    key: TlsSigningKey,
) -> Option<Arc<CertifiedKey>> {
    let spki = key.public_key()?;
    if leaf_spki(chain.first()?.as_ref())? != spki.as_ref() {
        return None;
    }
    Some(Arc::new(CertifiedKey::new(chain, Arc::new(key))))
}

/// One DER element at the front of `input` (X.690 §8.1, definite lengths in
/// minimal form): its tag, its whole encoding, its contents, and the rest.
fn der_element(input: &[u8]) -> Option<(u8, &[u8], &[u8], &[u8])> {
    let (&tag, after) = input.split_first()?;
    let (&first, after) = after.split_first()?;
    let (length, after) = match first {
        0..=0x7f => (usize::from(first), after),
        0x81..=0x84 => {
            let count = usize::from(first & 0x7f);
            let bytes = after.get(..count)?;
            if bytes[0] == 0 {
                return None;
            }
            let length = bytes.iter().fold(0usize, |n, &b| (n << 8) | usize::from(b));
            if length < 0x80 {
                return None;
            }
            (length, &after[count..])
        }
        _ => return None,
    };
    let contents = after.get(..length)?;
    let whole = &input[..input.len() - after.len() + length];
    Some((tag, whole, contents, &after[length..]))
}

/// The leaf's SubjectPublicKeyInfo, whole (RFC 5280 §4.1): Certificate,
/// then TBSCertificate's optional version, serialNumber, signature, issuer,
/// validity and subject, each with its expected tag.
fn leaf_spki(leaf: &[u8]) -> Option<&[u8]> {
    let (0x30, _, certificate, []) = der_element(leaf)? else {
        return None;
    };
    let (0x30, _, mut tbs, _) = der_element(certificate)? else {
        return None;
    };
    if tbs.first() == Some(&0xa0) {
        tbs = der_element(tbs)?.3;
    }
    for expected in [0x02, 0x30, 0x30, 0x30, 0x30] {
        let (tag, _, _, rest) = der_element(tbs)?;
        if tag != expected {
            return None;
        }
        tbs = rest;
    }
    match der_element(tbs)? {
        (0x30, spki, _, _) => Some(spki),
        _ => None,
    }
}

/// TLS 1.3 only, with stateful sessions, early data and key logging disabled
/// (TLS-9). The traffic secrets leave rustls only for the provider's own
/// records once the handshake is done. A client certificate is requested
/// only with `client`, and then required.
fn config(
    profile: hirsel_tls::TlsProfile,
    resolver: Arc<dyn ResolvesServerCert>,
    alpn: Vec<Vec<u8>>,
    client: Option<ClientCheck>,
) -> Result<(Arc<ServerConfig>, Option<Arc<OnceLock<VerifiedClient>>>), Outcome> {
    let provider = profile
        .owned()
        .map_or_else(provider, hirsel_tls::OwnedKex::provider);
    let (verifier, proof): (Arc<dyn ClientCertVerifier>, _) = match client {
        None => (WebPkiClientVerifier::no_client_auth(), None),
        Some(check) => {
            let proof = Arc::new(OnceLock::new());
            let chain =
                WebPkiClientVerifier::builder_with_provider(check.roots.clone(), provider.clone())
                    .build()
                    .map_err(|_| tls_failure(3, 0))?;
            let verifier = ClientVerifier {
                chain,
                check,
                proof: Arc::downgrade(&proof),
            };
            (Arc::new(verifier), Some(proof))
        }
    };
    let mut config = ServerConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(server_error)?
        .with_client_cert_verifier(verifier)
        .with_cert_resolver(resolver);
    config.session_storage = Arc::new(NoServerSessionStorage {});
    config.send_tls13_tickets = 0; // The cached identity owns no fleet keys.
    config.max_early_data_size = 0;
    config.enable_secret_extraction = true;
    config.alpn_protocols = alpn;
    Ok((Arc::new(config), proof))
}

fn io_failure(error: io::Error) -> Outcome {
    if error.raw_os_error().is_some() {
        transport(error)
    } else {
        // rustls's own read refusals: an oversized or malformed record.
        tls_failure(4, 0)
    }
}

/// The server's work between issue and delivery of `TLS_ACCEPT`: rustls's
/// unbuffered handshake over the provider's receive slot. Once both
/// Finished messages are through, the traffic secrets leave rustls for the
/// provider's own records (`records::Records`), as the client's do.
pub(crate) struct Handshake {
    profile: hirsel_tls::TlsProfile,
    connection: UnbufferedServerConnection,
    client_proof: Option<Arc<OnceLock<VerifiedClient>>>,
    rx: Slot,
    /// Bytes of `rx` offered to rustls: whole records only, so the call that
    /// processes the client's Finished never sees an application record.
    offered: usize,
    /// The handshake flights, encoded and not yet written. Only the handshake
    /// holds it; it may exceed a record when the chain is long.
    tx: Vec<u8>,
    sent: usize,
    /// Keeps the cached key alive for an in-flight handshake even if the
    /// designation is released concurrently; dropped when the handshake ends.
    _certified: Arc<CertifiedKey>,
}

/// A finished handshake: the chosen protocol, the verified client (only after
/// `accept_verified`) and the stream the halves share.
pub(crate) struct Finished {
    pub(crate) protocol: Option<Vec<u8>>,
    pub(crate) client: Option<VerifiedClient>,
    pub(crate) stream: Box<dyn SecureStream>,
}

impl Handshake {
    /// Advances the handshake: `Ok(Err(write))` waits for the socket in that
    /// direction.
    pub(crate) fn advance(&mut self, fd: i32) -> Result<Result<(), bool>, Outcome> {
        let socket = &mut SocketIo(fd);
        let result = self.step(socket);
        if result.is_err() {
            self.try_alert(socket);
        }
        result
    }

    fn step(&mut self, socket: &mut SocketIo) -> Result<Result<(), bool>, Outcome> {
        loop {
            let Self {
                connection,
                rx,
                offered,
                tx,
                sent,
                ..
            } = self;
            let status =
                connection.process_tls_records(&mut rx.bytes[rx.start..rx.start + *offered]);
            Slot::consume_cursor(&mut rx.start, &mut rx.end, status.discard);
            *offered -= status.discard;
            // Whether rustls waits for the client's next record.
            let wants_read = match status.state.map_err(server_error)? {
                ConnectionState::EncodeTlsData(mut data) => {
                    encode(tx, &mut data)?;
                    false
                }
                ConnectionState::TransmitTlsData(data) => {
                    if !flush(tx, sent, socket)? {
                        return Ok(Err(true));
                    }
                    data.done();
                    false
                }
                ConnectionState::BlockedHandshake | ConnectionState::WriteTraffic(_) => true,
                ConnectionState::PeerClosed | ConnectionState::Closed => {
                    return Err(tls_failure(5, 0));
                }
                _ => return Err(tls_failure(4, 0)),
            };
            if !wants_read {
                continue;
            }
            if !self.connection.is_handshaking() {
                return Ok(if flush(&mut self.tx, &mut self.sent, socket)? {
                    Ok(())
                } else {
                    Err(true)
                });
            }
            if !offer_record(&mut self.rx, &mut self.offered, socket)? {
                return Ok(Err(false));
            }
        }
    }

    /// Sends what rustls queued before it failed, ending with its fatal
    /// alert: a failure after the ServerHello (no common ALPN protocol, RFC
    /// 7301 §3.2) queues that flight ahead of the alert. rustls still holds
    /// ranges into the records it was reading, so it reads the same window.
    fn try_alert(&mut self, socket: &mut SocketIo) {
        loop {
            let Self {
                connection,
                rx,
                offered,
                tx,
                ..
            } = self;
            let status =
                connection.process_tls_records(&mut rx.bytes[rx.start..rx.start + *offered]);
            Slot::consume_cursor(&mut rx.start, &mut rx.end, status.discard);
            *offered -= status.discard;
            match status.state {
                Ok(ConnectionState::EncodeTlsData(mut data)) => {
                    if encode(tx, &mut data).is_err() {
                        return;
                    }
                }
                Ok(ConnectionState::TransmitTlsData(data)) => data.done(),
                _ => break,
            }
        }
        let _ = flush(&mut self.tx, &mut self.sent, socket);
    }

    /// The finished handshake's stream, sealing and opening in the provider's
    /// records with zero-copy sends where the socket's ring allows.
    pub(crate) fn finish(self, capacity: usize) -> Result<Finished, Outcome> {
        if self.connection.is_handshaking() {
            return Err(tls_failure(4, 0));
        }
        let protocol = self.connection.alpn_protocol().map(<[u8]>::to_vec);
        let client = self
            .client_proof
            .map(|proof| {
                Arc::into_inner(proof)
                    .and_then(OnceLock::into_inner)
                    .ok_or_else(|| tls_failure(4, 0))
            })
            .transpose()?;
        let (auth, name) = match &client {
            Some(client) => (hirsel_tls::PeerAuth::PrivatePkix, Some(client.name.text())),
            None => (hirsel_tls::PeerAuth::NoClientCertificate, None),
        };
        let evidence =
            hirsel_tls::PeerEvidence::from_tls(&self.connection, self.profile, auth, name)
                .map_err(|_| tls_failure(4, 0))?;
        let (secrets, kernel) = self
            .connection
            .dangerous_into_kernel_connection()
            .map_err(protocol_error)?;
        Ok(Finished {
            protocol,
            client,
            stream: Box::new(super::records::Records::new(
                secrets, kernel, self.rx, capacity, evidence,
            )?),
        })
    }
}

fn encode(
    tx: &mut Vec<u8>,
    data: &mut rustls::unbuffered::EncodeTlsData<'_, ServerConnectionData>,
) -> Result<(), Outcome> {
    let start = tx.len();
    tx.resize(start + MAX_WIRE, 0);
    let written = match data.encode(&mut tx[start..]) {
        Err(EncodeError::InsufficientSize(InsufficientSizeError { required_size })) => {
            tx.resize(start + required_size, 0);
            data.encode(&mut tx[start..])
        }
        other => other,
    }
    .map_err(|_| tls_failure(4, 0))?;
    tx.truncate(start + written);
    Ok(())
}

/// True once every encoded handshake byte reached the socket.
fn flush(tx: &mut Vec<u8>, sent: &mut usize, socket: &mut SocketIo) -> Result<bool, Outcome> {
    while *sent < tx.len() {
        match socket.write(&tx[*sent..]) {
            Ok(0) => return Err(transport(io::Error::from(io::ErrorKind::WriteZero))),
            Ok(n) => *sent += n,
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => return Ok(false),
            Err(error) => return Err(transport(error)),
        }
    }
    tx.clear();
    *sent = 0;
    Ok(true)
}

/// Extend the slice rustls sees by at most one wire record, keeping the
/// bytes it holds while it joins a fragmented handshake message.
fn offer_record(
    rx: &mut Slot,
    offered: &mut usize,
    socket: &mut SocketIo,
) -> Result<bool, Outcome> {
    loop {
        let next = &rx.bytes[rx.start + *offered..rx.end];
        if next.len() >= HEADER {
            let payload = payload_len(next);
            let size = if payload >= MAX_PAYLOAD {
                HEADER
            } else {
                HEADER + payload
            };
            if next.len() >= size {
                *offered += size;
                return Ok(true);
            }
        }
        match rx.read(socket) {
            Ok(0) => return Err(tls_failure(5, 0)),
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => return Ok(false),
            Err(error) => return Err(io_failure(error)),
        }
    }
}

/// Resolve or compile the server identity for `(designation, leaf SHA-256)`,
/// replay the ClientHello and send the server's first flight: `Err` is the
/// delivered failure, after its alert. Signing and cache-miss key loading
/// run here, off the slot.
#[allow(clippy::too_many_arguments)]
pub(crate) fn start(
    profile: hirsel_tls::TlsProfile,
    cache: &super::Cache,
    fd: i32,
    client_hello: &[u8],
    chain: Vec<CertificateDer<'static>>,
    designation: u64,
    document: &[u8],
    alpn: Vec<Vec<u8>>,
    client: Option<ClientCheck>,
    tickets: Vec<(u64, Arc<hirsel_core_net::secret_aead::SecretBytes>)>,
) -> Result<Handshake, Outcome> {
    let refuse_key = || {
        send_alert(fd, &INTERNAL_ERROR);
        tls_failure(8, 0)
    };
    let Some(leaf) = chain.first() else {
        return Err(refuse_key());
    };
    #[expect(clippy::unwrap_used, reason = "a SHA-256 digest is 32 bytes")]
    let leaf_sha256: [u8; 32] = sha256(leaf.as_ref()).as_ref().try_into().unwrap();
    let plain_accept = client.is_none();
    let cached = cache.lookup_server_identity(
        profile,
        designation,
        leaf_sha256,
        &chain,
        &alpn,
        plain_accept,
    );
    let (certified, cached_config) = match cached {
        Some(hit) => hit,
        None => {
            cache.record_server_pkcs8_parse();
            let key = match TlsSigningKey::load(document, TlsVerifyRole::Server) {
                Ok(key) => key,
                Err(KeyLoad::Invalid) => return Err(refuse_key()),
                Err(KeyLoad::Random(reason)) => hirsel_rt_kernel::run_stop::raise(
                    hirsel_rt_kernel::run_stop::Stop::from_bytes(reason.as_bytes()),
                ),
            };
            let Some(compiled) = certified(chain, key) else {
                return Err(refuse_key());
            };
            (
                cache.intern_server_cert(designation, leaf_sha256, compiled),
                None,
            )
        }
    };
    let (mut server_config, client_proof) = match cached_config {
        Some(server_config) => (server_config, None),
        None => {
            cache.record_server_config_build();
            let resolver = Arc::new(CachedCert(Arc::downgrade(&certified)));
            let (server_config, proof) = config(profile, resolver, alpn.clone(), client)?;
            if plain_accept {
                cache.remember_server_config(
                    profile,
                    designation,
                    leaf_sha256,
                    &certified,
                    alpn,
                    server_config.clone(),
                );
            }
            (server_config, proof)
        }
    };
    if !tickets.is_empty() {
        let config = Arc::make_mut(&mut server_config);
        config.ticketer = Arc::new(super::tickets::FleetTickets {
            keys: tickets,
            leaf: leaf_sha256,
        });
        config.send_tls13_tickets = 2;
    }
    let connection = UnbufferedServerConnection::new(server_config).map_err(server_error)?;
    let mut rx = Slot::bulk();
    rx.acquire();
    let Some(space) = rx.bytes.get_mut(..client_hello.len()) else {
        send_alert(fd, &INTERNAL_ERROR);
        return Err(tls_failure(4, 0));
    };
    space.copy_from_slice(client_hello);
    rx.end = client_hello.len();
    rx.rx_written = rx.end;
    let mut handshake = Handshake {
        profile,
        connection,
        client_proof,
        rx,
        offered: 0,
        tx: Vec::new(),
        sent: 0,
        _certified: certified,
    };
    handshake.advance(fd)?;
    Ok(handshake)
}
