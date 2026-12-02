//! TLS-9 server handshakes in the OS provider: rustls's `Acceptor`, a
//! TLS 1.3-only configuration with no session state, and the private key
//! parsed in place by ring behind the provider's own `SigningKey`.
use super::*;
use rustls::{
    CertificateError, DigitallySignedStruct, DistinguishedName, Error, RootCertStore, ServerConfig,
    ServerConnection, SignatureAlgorithm, SignatureScheme,
    client::danger::HandshakeSignatureValid,
    pki_types::{CertificateDer, SubjectPublicKeyInfoDer, UnixTime, alg_id},
    server::{
        Accepted, AcceptedAlert, ClientHello, NoServerSessionStorage, ResolvesServerCert,
        WebPkiClientVerifier,
        danger::{ClientCertVerified, ClientCertVerifier},
    },
    sign::{CertifiedKey, Signer, SigningKey, public_key_to_spki},
};
use std::fmt;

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
pub(crate) fn read_hello(
    acceptor: &mut rustls::server::Acceptor,
    fd: i32,
) -> Result<Option<Accepted>, Outcome> {
    let socket = &mut SocketIo(fd);
    loop {
        match acceptor.accept() {
            Ok(Some(accepted)) => return Ok(Some(accepted)),
            Ok(None) => {}
            Err((error, alert)) => {
                write_alert(fd, alert);
                return Err(server_error(error));
            }
        }
        match acceptor.read_tls(socket) {
            Ok(0) => return Err(tls_failure(5, 0)),
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => return Ok(None),
            Err(error) => return Err(io_failure(error)),
        }
    }
}

/// A server-side rustls failure as a `TlsFailure`. A client certificate's
/// failure is `Certificate(_)` (TLS-9): the client verifier reports a name
/// that is not single or not covered as `ApplicationVerificationFailure`,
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
pub(crate) struct ClientCheck {
    pub(crate) roots: Arc<RootCertStore>,
    pub(crate) rules: Vec<hirsel_core_net::TlsRule>,
    /// The socket's local port and the roots' pin, which every rule holds.
    pub(crate) port: u16,
    pub(crate) pin: hirsel_core_net::TlsTrust,
}

/// Mandatory client authentication over webpki's chain, validity and
/// `id-kp-clientAuth` checks, then the name and coverage checks. It names
/// no authority in its CertificateRequest.
#[derive(Debug)]
struct ClientVerifier {
    chain: Arc<dyn ClientCertVerifier>,
    rules: Vec<hirsel_core_net::TlsRule>,
    port: u16,
    pin: hirsel_core_net::TlsTrust,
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
        let covered = client_name(end_entity.as_ref()).is_some_and(|name| {
            self.rules
                .iter()
                .any(|rule| rule.permits(&name, self.port, self.pin))
        });
        if !covered {
            return Err(Error::InvalidCertificate(
                CertificateError::ApplicationVerificationFailure,
            ));
        }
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

/// The client's name (TLS-9): the leaf's subject alternative name extension
/// holds exactly one `dNSName` or `iPAddress` entry, and a `dNSName` is no
/// wildcard; normalised as TLS-1 normalises a name. Other entry types and
/// the subject's common name are ignored.
pub(crate) fn client_name(leaf: &[u8]) -> Option<hirsel_core_net::Name> {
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
        let (tag, _, contents, rest) = der_element(tbs)?;
        match tag {
            0x81 | 0x82 => tbs = rest,
            0xa3 => break contents,
            _ => return None,
        }
    };
    let (0x30, _, mut extensions, _) = der_element(extensions)? else {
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
        let (0x04, _, value, _) = der_element(value)? else {
            return None;
        };
        let (0x30, _, mut names, _) = der_element(value)? else {
            return None;
        };
        let mut found = None;
        while !names.is_empty() {
            let (tag, _, name, rest) = der_element(names)?;
            names = rest;
            let name = match tag {
                0x82 => {
                    let name = std::str::from_utf8(name).ok()?;
                    if name.contains('*') {
                        return None;
                    }
                    hirsel_core_net::Name::parse(name)?
                }
                0x87 => hirsel_core_net::Name::Ip(match name.len() {
                    4 => std::net::IpAddr::from(<[u8; 4]>::try_from(name).unwrap()),
                    16 => std::net::IpAddr::from(<[u8; 16]>::try_from(name).unwrap()),
                    _ => return None,
                }),
                _ => continue,
            };
            if found.replace(name).is_some() {
                return None;
            }
        }
        return found;
    }
    None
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
    P256(ring::signature::EcdsaKeyPair),
    Rsa(ring::signature::RsaKeyPair),
}

/// `secret.sign`'s three kinds, read from the document's algorithm
/// identifier. ring's loaders borrow the document and never copy it; any
/// other algorithm, P-384 among them, is no key of ours.
pub(crate) struct ServerKey {
    pair: Arc<Pair>,
    spki: SubjectPublicKeyInfoDer<'static>,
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

impl ServerKey {
    pub(crate) fn load(document: &[u8]) -> Result<Self, KeyLoad> {
        use ring::signature::{self, KeyPair};
        let (pair, spki) = match pkcs8_algorithm(document).ok_or(KeyLoad::Invalid)? {
            ED25519_OID => {
                let pair = signature::Ed25519KeyPair::from_pkcs8_maybe_unchecked(document)
                    .map_err(|_| KeyLoad::Invalid)?;
                let spki = public_key_to_spki(&alg_id::ED25519, pair.public_key());
                (Pair::Ed25519(pair), spki)
            }
            EC_OID => {
                let pair = signature::EcdsaKeyPair::from_pkcs8(
                    &signature::ECDSA_P256_SHA256_ASN1_SIGNING,
                    document,
                    &ring::rand::SystemRandom::new(),
                )
                .map_err(|error| {
                    // ring 0.17.14 exposes the nonce-key RNG failure as a diagnostic.
                    if error.to_string() == "RNG failed" {
                        KeyLoad::Random("tls.accept: P-256 key loading: RNG failed")
                    } else {
                        KeyLoad::Invalid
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
        })
    }
}

impl fmt::Debug for ServerKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ServerKey")
    }
}

/// TLS 1.3 schemes only (RFC 8446 §4.2.3): RSA signs with PSS.
const RSA_SCHEMES: [SignatureScheme; 3] = [
    SignatureScheme::RSA_PSS_SHA512,
    SignatureScheme::RSA_PSS_SHA384,
    SignatureScheme::RSA_PSS_SHA256,
];

impl SigningKey for ServerKey {
    fn choose_scheme(&self, offered: &[SignatureScheme]) -> Option<Box<dyn Signer>> {
        let scheme = match &*self.pair {
            Pair::Ed25519(_) => Some(SignatureScheme::ED25519),
            Pair::P256(_) => Some(SignatureScheme::ECDSA_NISTP256_SHA256),
            Pair::Rsa(_) => RSA_SCHEMES.into_iter().find(|s| offered.contains(s)),
        }
        .filter(|scheme| offered.contains(scheme))?;
        Some(Box::new(ServerSigner {
            pair: self.pair.clone(),
            scheme,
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

struct ServerSigner {
    pair: Arc<Pair>,
    scheme: SignatureScheme,
}

impl fmt::Debug for ServerSigner {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ServerSigner")
    }
}

impl Signer for ServerSigner {
    fn sign(&self, message: &[u8]) -> Result<Vec<u8>, Error> {
        use ring::signature;
        let random = ring::rand::SystemRandom::new();
        // Signing fails only when host randomness does: terminal (TLS-8).
        Ok(match &*self.pair {
            Pair::Ed25519(pair) => pair.sign(message).as_ref().to_vec(),
            Pair::P256(pair) => match pair.sign(&random, message) {
                Ok(signature) => signature.as_ref().to_vec(),
                Err(_) => hirsel_rt_kernel::run_stop::raise(
                    hirsel_rt_kernel::run_stop::Stop::from_static(
                        b"tls.accept: P-256 signing: RNG failed",
                    ),
                ),
            },
            Pair::Rsa(pair) => {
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
        .get_or_init(|| Arc::new(rustls::crypto::ring::default_provider()))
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
    key: ServerKey,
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

/// TLS 1.3 only, no session cache, no tickets, no early data, no key log
/// and no secret extraction (TLS-9). A client certificate is requested only
/// with `client`, and then required.
pub(crate) fn config(
    resolver: Arc<dyn ResolvesServerCert>,
    alpn: Vec<Vec<u8>>,
    client: Option<ClientCheck>,
) -> Result<Arc<ServerConfig>, Outcome> {
    let provider = provider();
    let verifier: Arc<dyn ClientCertVerifier> = match client {
        None => WebPkiClientVerifier::no_client_auth(),
        Some(ClientCheck {
            roots,
            rules,
            port,
            pin,
        }) => Arc::new(ClientVerifier {
            chain: WebPkiClientVerifier::builder_with_provider(roots, provider.clone())
                .build()
                .map_err(|_| tls_failure(3, 0))?,
            rules,
            port,
            pin,
        }),
    };
    let mut config = ServerConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(server_error)?
        .with_client_cert_verifier(verifier)
        .with_cert_resolver(resolver);
    config.session_storage = Arc::new(NoServerSessionStorage {});
    config.send_tls13_tickets = 0;
    config.alpn_protocols = alpn;
    Ok(Arc::new(config))
}

/// A server half's session over rustls's buffered connection.
pub(crate) struct ServerStream {
    pub(crate) connection: ServerConnection,
    read_end: Option<Outcome>,
    write_error: Option<Outcome>,
}

impl ServerStream {
    pub(crate) fn new(connection: ServerConnection) -> Self {
        Self {
            connection,
            read_end: None,
            write_error: None,
        }
    }

    /// Pending carries the desired direction, false for read or true for write.
    pub(crate) fn handshake(&mut self, fd: i32) -> Result<Result<(), bool>, Outcome> {
        let socket = &mut SocketIo(fd);
        loop {
            while self.connection.wants_write() {
                match self.connection.write_tls(socket) {
                    Ok(_) => {}
                    Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                        return Ok(Err(true));
                    }
                    Err(error) => return Err(transport(error)),
                }
            }
            if !self.connection.is_handshaking() {
                return Ok(Ok(()));
            }
            match self.connection.read_tls(socket) {
                Ok(0) => return Err(tls_failure(5, 0)),
                Ok(_) => {}
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => return Ok(Err(false)),
                Err(error) => return Err(io_failure(error)),
            }
            if let Err(error) = self.connection.process_new_packets() {
                let _ = self.connection.write_tls(socket);
                return Err(server_error(error));
            }
        }
    }

    fn flush(&mut self, socket: &mut SocketIo) -> Result<bool, Outcome> {
        while self.connection.wants_write() {
            match self.connection.write_tls(socket) {
                Ok(_) => {}
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => return Ok(false),
                Err(error) => return Err(transport(error)),
            }
        }
        Ok(true)
    }

    /// True once a receive has plaintext, end of stream or an error.
    fn read_ready(&mut self, socket: &mut SocketIo) -> bool {
        if let Err(error) = self.flush(socket) {
            self.write_error.get_or_insert(error);
        }
        loop {
            if self.read_end.is_some() {
                return true;
            }
            match self.connection.process_new_packets() {
                Ok(state) if state.plaintext_bytes_to_read() != 0 => return true,
                Ok(state) if state.peer_has_closed() => {
                    self.read_end = Some(count(0));
                    return true;
                }
                Ok(_) => {}
                Err(error) => {
                    let _ = self.connection.write_tls(socket);
                    self.read_end = Some(server_error(error));
                    return true;
                }
            }
            match self.connection.read_tls(socket) {
                // The transport ended without close_notify.
                Ok(0) => self.read_end = Some(tls_failure(6, 0)),
                Ok(_) => {}
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => return false,
                Err(error) => self.read_end = Some(io_failure(error)),
            }
        }
    }
}

fn io_failure(error: io::Error) -> Outcome {
    if error.raw_os_error().is_some() {
        transport(error)
    } else {
        // rustls's own read refusals: an oversized or malformed record.
        tls_failure(4, 0)
    }
}

impl SecureStream for ServerStream {
    fn receive(&mut self, fd: i32, plaintext: &mut [u8]) -> Option<Outcome> {
        if plaintext.is_empty() {
            return Some(self.read_end.unwrap_or_else(|| count(0)));
        }
        if !self.read_ready(&mut SocketIo(fd)) {
            return None;
        }
        match self.connection.reader().read(plaintext) {
            Ok(n) if n != 0 => Some(count(n)),
            _ => Some(self.read_end.unwrap_or_else(|| count(0))),
        }
    }

    fn ready(&mut self, fd: i32) -> Option<Outcome> {
        self.read_ready(&mut SocketIo(fd)).then(|| count(0))
    }

    fn send(&mut self, fd: i32, _: ZeroCopy, prefix: &[u8], tail: &[u8]) -> Option<Outcome> {
        let mut socket = SocketIo(fd);
        let mut committed = 0;
        let result = (|| {
            if let Some(error) = self.write_error {
                return Err(error);
            }
            for record in [prefix, tail]
                .into_iter()
                .flat_map(|part| part.chunks(RECORD))
            {
                if !self.flush(&mut socket)? {
                    return Ok(false);
                }
                let n = self
                    .connection
                    .writer()
                    .write(record)
                    .map_err(|_| tls_failure(4, 0))?;
                committed += n;
                if n != record.len() {
                    return Ok(false);
                }
            }
            self.flush(&mut socket)
        })();
        if let Err(error) = result {
            self.write_error = Some(error);
            if committed == 0 {
                return Some(error);
            }
        }
        (committed != 0 || matches!(result, Ok(true))).then(|| count(committed))
    }

    fn shutdown(&mut self, fd: i32) {
        if self.write_error.is_none() {
            self.connection.send_close_notify();
            let _ = self.flush(&mut SocketIo(fd));
        }
    }
}

/// The server's work between issue and delivery of `TLS_ACCEPT`.
pub(crate) struct Handshake {
    pub(crate) stream: ServerStream,
    /// Keeps the cached key alive for an in-flight handshake even if the
    /// designation is released concurrently; dropped when the handshake ends.
    _certified: Arc<CertifiedKey>,
}

impl Handshake {
    /// The finished stream; this handshake's strong reference to the key drops.
    pub(crate) fn finish(self) -> ServerStream {
        self.stream
    }
}

/// Resolve or compile the server identity for `(designation, leaf SHA-256)`
/// and start the handshake: `Err` is the delivered failure, after its alert.
/// Signing and cache-miss key loading run off the slot.
#[allow(clippy::too_many_arguments)]
pub(crate) fn start(
    cache: &super::Cache,
    fd: i32,
    accepted: Accepted,
    chain: Vec<CertificateDer<'static>>,
    designation: u64,
    document: &[u8],
    alpn: Vec<Vec<u8>>,
    client: Option<ClientCheck>,
) -> Result<Handshake, Outcome> {
    let refuse_key = || {
        send_alert(fd, &INTERNAL_ERROR);
        tls_failure(8, 0)
    };
    let Some(leaf) = chain.first() else {
        return Err(refuse_key());
    };
    let leaf_sha256: [u8; 32] = sha256(leaf.as_ref()).as_ref().try_into().unwrap();
    let plain_accept = client.is_none();
    let (certified, server_config) = if let Some((certified, cached_config)) =
        cache.lookup_server_identity(designation, leaf_sha256, &chain, &alpn, plain_accept)
    {
        let server_config = match cached_config {
            Some(server_config) => server_config,
            None => {
                cache.record_server_config_build();
                let resolver = Arc::new(CachedCert(Arc::downgrade(&certified)));
                let server_config = config(resolver, alpn.clone(), client)?;
                if plain_accept {
                    cache.remember_server_config(
                        designation,
                        leaf_sha256,
                        &certified,
                        alpn,
                        server_config.clone(),
                    );
                }
                server_config
            }
        };
        (certified, server_config)
    } else {
        cache.record_server_pkcs8_parse();
        let key = match ServerKey::load(document) {
            Ok(key) => key,
            Err(KeyLoad::Invalid) => return Err(refuse_key()),
            Err(KeyLoad::Random(reason)) => hirsel_rt_kernel::run_stop::raise(
                hirsel_rt_kernel::run_stop::Stop::from_bytes(reason.as_bytes()),
            ),
        };
        let Some(compiled) = certified(chain, key) else {
            return Err(refuse_key());
        };
        let certified = cache.intern_server_cert(designation, leaf_sha256, compiled);
        cache.record_server_config_build();
        let resolver = Arc::new(CachedCert(Arc::downgrade(&certified)));
        let server_config = config(resolver, alpn.clone(), client)?;
        if plain_accept {
            cache.remember_server_config(
                designation,
                leaf_sha256,
                &certified,
                alpn,
                server_config.clone(),
            );
        }
        (certified, server_config)
    };
    match accepted.into_connection(server_config) {
        Ok(connection) => Ok(Handshake {
            stream: ServerStream::new(connection),
            _certified: certified,
        }),
        Err((error, alert)) => {
            write_alert(fd, alert);
            Err(server_error(error))
        }
    }
}
