//! The OS provider's TLS sessions. Socket reads and writes never block.
mod cache;
mod client_auth;
pub mod gcm;
pub mod packet_cipher;
pub mod platform;
pub mod records;
mod rustls_stream;
pub(crate) mod server;
mod tickets;

use crate::{
    net::{SecureStream, ZeroCopy, tls_failure},
    os_net,
    provider::*,
};
use hirsel_core_net::{
    Name,
    scram::Binding,
    tls::{HEADER, MAX_WIRE, RECORD},
};
use hirsel_rt_kernel::provider::*;
use hirsel_rt_reactor::TlsSettings as Settings;
#[cfg(feature = "unit-check")]
pub use records::TX_TEST_LIMIT;
pub(crate) use records::{Opened, OwnedRecords};
use rustls::{
    CertificateError, ClientConfig, ProtocolVersion, client::UnbufferedClientConnection,
    pki_types::ServerName,
};
use std::{
    io::{self, Read, Write},
    sync::Arc,
};
#[cfg(feature = "unit-check")]
pub use tickets::TEST_TICKET_TIME_MS;

const MAX_PAYLOAD: usize = MAX_WIRE - HEADER;
/// The default transmit slot also sizes the stock receive slots.
const BULK: usize = Settings::DEFAULT.committed_ciphertext;
const FREE_BULK: usize = 2;

pub use cache::{Cache, ServerStats, UNWRAP_CACHE_CAP};
pub(crate) use client_auth::Presenting;

pub(crate) enum Handshake {
    Done,
    Socket { write: bool },
    Trust,
}

pub struct Stream {
    profile: hirsel_tls::TlsProfile,
    name: Name,
    auth: hirsel_tls::PeerAuth,
    trust: Option<platform::Job>,
    tls: rustls_stream::RustlsStream,
    verifier: Option<Arc<platform::Deferred>>,
    /// `connect_presenting`'s credential and the server's request for it.
    presenting: Option<Arc<Presenting>>,
    tx_capacity: usize,
}

impl Stream {
    pub(crate) fn new(
        profile: hirsel_tls::TlsProfile,
        name: Name,
        config: Arc<ClientConfig>,
        auth: hirsel_tls::PeerAuth,
        presenting: Option<Arc<Presenting>>,
        tx_capacity: usize,
    ) -> Result<Self, Outcome> {
        Self::with_config(profile, name, config, auth, None, presenting, tx_capacity)
    }

    pub(crate) fn platform(
        profile: hirsel_tls::TlsProfile,
        name: Name,
        alpn: Vec<Vec<u8>>,
        presenting: Option<Arc<Presenting>>,
        tx_capacity: usize,
    ) -> Result<Self, Outcome> {
        let (config, verifier) = platform::configure(profile, alpn, presenting.clone())?;
        Self::with_config(
            profile,
            name,
            config,
            hirsel_tls::PeerAuth::PublicPkix,
            Some(verifier),
            presenting,
            tx_capacity,
        )
    }

    fn with_config(
        profile: hirsel_tls::TlsProfile,
        name: Name,
        config: Arc<ClientConfig>,
        auth: hirsel_tls::PeerAuth,
        verifier: Option<Arc<platform::Deferred>>,
        presenting: Option<Arc<Presenting>>,
        tx_capacity: usize,
    ) -> Result<Self, Outcome> {
        let server_name = match &name {
            Name::Ip(ip) => ServerName::from(*ip),
            Name::Dns(dns) => {
                ServerName::try_from(dns.to_string()).map_err(|_| tls_failure(1, 0))?
            }
        };
        let connection =
            UnbufferedClientConnection::new(config, server_name).map_err(protocol_error)?;
        Ok(Self {
            profile,
            name,
            auth,
            tls: rustls_stream::RustlsStream::new(connection),
            verifier,
            presenting,
            trust: None,
            tx_capacity,
        })
    }

    pub fn waiting_for_trust(&self) -> bool {
        self.trust.is_some()
    }

    pub(crate) fn handshake(&mut self, fd: i32, token: u64) -> Result<Handshake, Outcome> {
        if let Some(job) = &self.trust {
            let Some(answer) = job.answer() else {
                return Ok(Handshake::Trust);
            };
            answer?;
            self.trust = None;
        }
        let result = self
            .tls
            .advance(&mut SocketIo(fd), true, self.verifier.as_deref());
        self.tls.rx.release();
        let result = result?;
        if let Some(verifier) = &self.verifier {
            self.trust = platform::Job::begin(verifier, token)?;
            if self.trust.is_some() {
                return Ok(Handshake::Trust);
            }
        }
        Ok(match result {
            Ok(()) => Handshake::Done,
            Err(write) => Handshake::Socket { write },
        })
    }

    /// The verified handshake's results. A presenting client whose server
    /// asked for no certificate, or for none its key signs, sends
    /// `close_notify` once and fails with no application byte (TLS-1).
    pub(crate) fn finish(
        mut self,
        fd: i32,
        protocol: &mut [u8],
        peer: &mut [u8; 32],
    ) -> Result<(usize, Binding, Box<dyn SecureStream>), Outcome> {
        if let Some(presenting) = self.presenting.take()
            && let Err(outcome) = presenting.verdict()
        {
            self.tls.shutdown(fd);
            return Err(outcome);
        }
        let evidence = hirsel_tls::PeerEvidence::from_tls(
            &self.tls.connection,
            self.profile,
            self.auth,
            Some(self.name.text()),
        )
        .map_err(|_| tls_failure(4, 0))?;
        let chosen = self.tls.connection.alpn_protocol().unwrap_or_default();
        let len = chosen.len();
        protocol[..len].copy_from_slice(chosen);
        let Some(leaf) = self
            .tls
            .connection
            .peer_certificates()
            .and_then(|chain| chain.first())
        else {
            return Err(tls_failure(4, 0));
        };
        peer.copy_from_slice(sha256(leaf.as_ref()).as_ref());
        let binding = certificate_binding(leaf.as_ref()).unwrap_or_default();
        let stream: Box<dyn SecureStream> =
            if self.tls.connection.protocol_version() == Some(ProtocolVersion::TLSv1_3) {
                let (secrets, kernel) = self
                    .tls
                    .connection
                    .dangerous_into_kernel_connection()
                    .map_err(protocol_error)?;
                Box::new(records::Records::new(
                    secrets,
                    kernel,
                    self.tls.rx,
                    self.tx_capacity,
                    evidence,
                )?)
            } else {
                self.tls.evidence = Some(evidence);
                Box::new(self.tls)
            };
        Ok((len, binding, stream))
    }
}

thread_local! {
    static FREE: std::cell::RefCell<Vec<Box<[u8]>>> = const { std::cell::RefCell::new(Vec::new()) };
}

#[cfg(feature = "unit-check")]
pub fn seed_test_slot(tail: u8) -> usize {
    let mut bytes = vec![0; BULK].into_boxed_slice();
    bytes[BULK - 1] = tail;
    let address = bytes.as_ptr().addr();
    FREE.with_borrow_mut(|free| {
        free.clear();
        free.push(bytes);
    });
    address
}

#[cfg(feature = "unit-check")]
pub fn inspect_test_slots(inspect: impl FnOnce(&[Box<[u8]>])) {
    FREE.with_borrow(|free| inspect(free));
}

#[cfg(feature = "unit-check")]
pub fn inspect_test_slot(address: usize, inspect: impl FnOnce(Option<&[u8]>)) {
    FREE.with_borrow(|free| {
        let slot = free.iter().find(|slot| slot.as_ptr().addr() == address);
        inspect(slot.map(Box::as_ref));
    });
}

/// One runtime-owned byte slot, with a cursor for nonblocking socket I/O.
///
/// A bulk slot holds its bytes only while they hold data: it takes them from
/// the thread's free list when it is written and returns them once empty, so
/// an idle connection keeps no slot bytes.
struct Slot {
    bytes: Box<[u8]>,
    lazy_capacity: Option<usize>,
    start: usize,
    end: usize,
    /// The furthest a socket read or `fill` wrote. Compaction and in-place
    /// decryption can leave plaintext above the current cursor.
    rx_written: usize,
}

impl Slot {
    fn new(capacity: usize) -> Self {
        Self {
            bytes: vec![0; capacity].into_boxed_slice(),
            lazy_capacity: None,
            start: 0,
            end: 0,
            rx_written: 0,
        }
    }

    fn bulk() -> Self {
        Self::lazy(BULK)
    }

    fn lazy(capacity: usize) -> Self {
        let mut slot = Self::new(0);
        slot.lazy_capacity = Some(capacity);
        slot
    }

    fn acquire(&mut self) {
        if self.bytes.is_empty()
            && let Some(capacity) = self.lazy_capacity
        {
            self.bytes = (capacity == BULK)
                .then(|| FREE.with_borrow_mut(Vec::pop))
                .flatten()
                .unwrap_or_else(|| vec![0; capacity].into_boxed_slice());
        }
    }

    /// Scrubs bytes written on receive before returning an empty lazy slot.
    fn release(&mut self) {
        if self.start != self.end || self.lazy_capacity.is_none() || self.bytes.is_empty() {
            return;
        }
        if self.rx_written != 0 {
            zeroize::zeroize_bytes(&mut self.bytes[..self.rx_written]);
            self.rx_written = 0;
        }
        let bytes = std::mem::take(&mut self.bytes);
        if bytes.len() == BULK {
            let _ = FREE.try_with(|free| {
                let mut free = free.borrow_mut();
                if free.len() < FREE_BULK {
                    free.push(bytes);
                }
            });
        }
        self.start = 0;
        self.end = 0;
    }

    fn consume(&mut self, n: usize) {
        Self::consume_cursor(&mut self.start, &mut self.end, n);
    }

    fn consume_cursor(start: &mut usize, end: &mut usize, n: usize) {
        *start += n;
        if *start == *end {
            *start = 0;
            *end = 0;
        }
    }

    fn compact(&mut self) {
        if self.start != 0 {
            self.bytes.copy_within(self.start..self.end, 0);
            self.end -= self.start;
            self.start = 0;
        }
    }

    fn read(&mut self, socket: &mut SocketIo) -> io::Result<usize> {
        self.acquire();
        self.compact();
        let space = &mut self.bytes[self.end..];
        if space.is_empty() {
            return Err(io::Error::from(io::ErrorKind::InvalidData));
        }
        let n = socket.read(space)?;
        self.end += n;
        self.rx_written = self.rx_written.max(self.end);
        Ok(n)
    }

    /// Replaces an empty slot's contents with one decrypted record.
    fn fill(&mut self, record: &[u8]) {
        self.acquire();
        self.bytes[..record.len()].copy_from_slice(record);
        self.end = record.len();
        self.rx_written = self.rx_written.max(self.end);
    }

    fn flush(&mut self, socket: &mut SocketIo) -> io::Result<bool> {
        while self.start < self.end {
            match socket.write(&self.bytes[self.start..self.end]) {
                Ok(0) => return Err(io::Error::from(io::ErrorKind::WriteZero)),
                Ok(n) => self.consume(n),
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => return Ok(false),
                Err(error) => return Err(error),
            }
        }
        Ok(true)
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        self.start = self.end;
        self.release();
    }
}

fn payload_len(header: &[u8]) -> usize {
    usize::from(u16::from_be_bytes([header[3], header[4]]))
}

pub fn sha256(bytes: &[u8]) -> ring::digest::Digest {
    ring::digest::digest(&ring::digest::SHA256, bytes)
}

fn count(value: usize) -> Outcome {
    Outcome {
        value: value as u64,
        ..Outcome::default()
    }
}

pub(crate) fn protocol_error(error: rustls::Error) -> Outcome {
    match error {
        rustls::Error::AlertReceived(alert) => tls_failure(4, u8::from(alert)),
        rustls::Error::InvalidCertificate(error) => tls_failure(
            0,
            match error {
                CertificateError::UnknownIssuer => 0,
                CertificateError::NotValidForName
                | CertificateError::NotValidForNameContext { .. } => 1,
                CertificateError::Expired | CertificateError::ExpiredContext { .. } => 2,
                CertificateError::NotValidYet | CertificateError::NotValidYetContext { .. } => 3,
                _ => 4,
            },
        ),
        rustls::Error::NoCertificatesPresented | rustls::Error::UnsupportedNameType => {
            tls_failure(0, 4)
        }
        _ => tls_failure(4, 0),
    }
}

fn transport(error: io::Error) -> Outcome {
    let code = error.raw_os_error().unwrap_or(libc::EIO);
    if matches!(code, libc::ECONNRESET | libc::EPIPE | libc::ETIMEDOUT) {
        os_net::signal(5)
    } else {
        os_net::error(code)
    }
}

/// A synchronous borrow of the nonblocking fd in the current socket callback.
struct SocketIo(i32);

impl Read for SocketIo {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        os_net::retry(|| unsafe { libc::recv(self.0, buf.as_mut_ptr().cast(), buf.len(), 0) })
            .map(|n| n as usize)
            .map_err(io::Error::from_raw_os_error)
    }
}
impl Write for SocketIo {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        os_net::retry(|| unsafe {
            libc::send(self.0, buf.as_ptr().cast(), buf.len(), libc::MSG_NOSIGNAL)
        })
        .map(|n| n as usize)
        .map_err(io::Error::from_raw_os_error)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// X.509 Certificate contains TBSCertificate, signatureAlgorithm and
/// signatureValue. rustls has already verified the leaf; select the digest
/// from the outer AlgorithmIdentifier, including the explicit PSS hash.
fn certificate_binding(leaf: &[u8]) -> Option<Binding> {
    use ring::digest::{SHA256, SHA384, SHA512};
    let (certificate, _) = der_field(leaf, 0x30)?;
    let (_, rest) = der_field(certificate, 0x30)?;
    let (signature_algorithm, _) = der_field(rest, 0x30)?;
    let (oid, parameters) = der_field(signature_algorithm, 0x06)?;
    const RSA: &[u8] = b"\x2a\x86\x48\x86\xf7\x0d\x01\x01";
    const ECDSA_SHA2: &[u8] = b"\x2a\x86\x48\xce\x3d\x04\x03";
    const SHA2: &[u8] = b"\x60\x86\x48\x01\x65\x03\x04\x02";
    let algorithm = match (oid.strip_prefix(RSA), oid.strip_prefix(ECDSA_SHA2)) {
        (Some([0x04 | 0x05 | 0x0b]), _) | (_, Some([2])) => &SHA256,
        (Some([0x0c]), _) | (_, Some([3])) => &SHA384,
        (Some([0x0d]), _) | (_, Some([4])) => &SHA512,
        (Some([0x0a]), _) => {
            let (parameters, _) = der_field(parameters, 0x30)?;
            if parameters.first() != Some(&0xa0) {
                // RSASSA-PSS-params defaults the hash to SHA-1.
                &SHA256
            } else {
                let (hash, _) = der_field(parameters, 0xa0)?;
                let (hash, _) = der_field(hash, 0x30)?;
                let (oid, _) = der_field(hash, 0x06)?;
                match oid.strip_prefix(SHA2) {
                    Some([1]) => &SHA256,
                    Some([2]) => &SHA384,
                    Some([3]) => &SHA512,
                    _ if oid == b"\x2b\x0e\x03\x02\x1a" => &SHA256,
                    _ => return None,
                }
            }
        }
        _ if oid == b"\x2a\x86\x48\xce\x3d\x04\x01" => &SHA256,
        _ => return None,
    };
    Binding::from_bytes(ring::digest::digest(algorithm, leaf).as_ref())
}

fn der_field(bytes: &[u8], tag: u8) -> Option<(&[u8], &[u8])> {
    let [actual, length, tail @ ..] = bytes else {
        return None;
    };
    if *actual != tag {
        return None;
    }
    if *length < 0x80 {
        return tail.split_at_checked(usize::from(*length));
    }
    let size = usize::from(*length & 0x7f);
    if size == 0 || size > size_of::<usize>() {
        return None;
    }
    let (encoded, content) = tail.split_at_checked(size)?;
    let length = encoded
        .iter()
        .fold(0usize, |n, &b| (n << 8) | usize::from(b));
    content.split_at_checked(length)
}
