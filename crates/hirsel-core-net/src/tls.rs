//! TLS-1 input validation shared by both provider call forms.

use crate::{Name, TlsTrust};
use hirsel_config_schema::host_v1;
use rustls::{
    RootCertStore,
    pki_types::{CertificateDer, pem::PemObject},
};
use sec1::der::{
    Reader, SliceReader, Tag, Tagged,
    asn1::{AnyRef, BitStringRef},
};

pub fn verification_name(bytes: &[u8]) -> Option<Name> {
    Name::parse(std::str::from_utf8(bytes).ok()?)
}

/// Whether `bytes` can be a `server_name` that `tls.hello` hands out
/// (TLS-9): empty, or a name rustls reads as a DNS name (underscores
/// allowed), already lowercase and without its trailing dot.
pub fn hello_name(bytes: &[u8]) -> bool {
    let Ok(name) = std::str::from_utf8(bytes) else {
        return false;
    };
    name.is_empty()
        || (name.len() <= 253
            && !name.ends_with('.')
            && !name.bytes().any(|b| b.is_ascii_uppercase())
            && name.parse::<std::net::IpAddr>().is_err()
            && rustls::pki_types::DnsName::try_from(name).is_ok())
}

/// The ALPN offers of a ClientHello in wire form (RFC 7301 §3.1's
/// `ProtocolNameList` body, TLS-9): each name its one-byte length and that
/// many bytes, in the client's order. `None` unless the bytes tile exactly
/// into nonempty names.
pub fn alpn_offers(mut wire: &[u8]) -> Option<Vec<&[u8]>> {
    let mut names = Vec::new();
    while let Some((&len, rest)) = wire.split_first() {
        let (name, rest) = rest
            .split_at_checked(usize::from(len))
            .filter(|_| len > 0)?;
        names.push(name);
        wire = rest;
    }
    Some(names)
}

/// A served `Hello`'s room: the 253-byte name, then offers bounded by the
/// ALPN extension's two-byte length.
pub const HELLO_ROOM: u64 = 253 + u16::MAX as u64;

/// The one-byte length of an RFC 7301 ProtocolName.
pub const ALPN_NAME_MAX: usize = 255;
pub const RECORD: usize = 16 * 1024;
/// Leave room for the other ClientHello fields in the two-record handshake slot.
const ALPN_COUNT_MAX: usize = RECORD / (1 + ALPN_NAME_MAX);
pub const HEADER: usize = 5;
pub const MAX_WIRE: usize = HEADER + RECORD + 2048;
pub const TLS13_WIRE: usize = HEADER + RECORD + 1 + 16;
pub const CONTROL_HEADROOM: usize = 64;

/// The TLS setting a host document refused, or its document as a whole.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SettingFailure {
    Document,
    AlpnCount,
    TicketCache,
    CommittedCiphertext,
}

/// The host TLS settings could not be read or validated.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ConfiguredError {
    setting: SettingFailure,
    message: String,
}

impl ConfiguredError {
    pub(crate) fn new(setting: SettingFailure, message: String) -> Self {
        Self { setting, message }
    }

    pub fn setting(&self) -> SettingFailure {
        self.setting
    }
}

impl std::fmt::Display for ConfiguredError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for ConfiguredError {}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Settings {
    pub alpn_count: usize,
    pub ticket_cache: usize,
    pub committed_ciphertext: usize,
}

impl Default for Settings {
    fn default() -> Self {
        Self::DEFAULT
    }
}

impl Settings {
    pub const DEFAULT: Self = Self {
        alpn_count: 16,
        ticket_cache: 16 * 1024 * 1024,
        committed_ciphertext: 16 * TLS13_WIRE + CONTROL_HEADROOM,
    };

    pub(crate) fn bind<E>(
        input: host_v1::TlsSettings,
        check: impl Fn(&'static str, u32, u32, u32) -> Result<u32, E>,
    ) -> Result<Self, E> {
        let field = |name, value: Option<u32>, default: usize, min: usize, max: usize| {
            check(
                name,
                value.unwrap_or(default as u32),
                min as u32,
                max as u32,
            )
            .map(|value| value as usize)
        };
        Ok(Self {
            alpn_count: field(
                "host.tls.alpn_count",
                input.alpn_count,
                Self::DEFAULT.alpn_count,
                1,
                ALPN_COUNT_MAX,
            )?,
            ticket_cache: field(
                "host.tls.ticket_cache",
                input.ticket_cache,
                Self::DEFAULT.ticket_cache,
                0,
                64 * 1024 * 1024,
            )?,
            committed_ciphertext: field(
                "host.tls.committed_ciphertext",
                input.committed_ciphertext,
                Self::DEFAULT.committed_ciphertext,
                2 * MAX_WIRE,
                Self::DEFAULT.committed_ciphertext,
            )?,
        })
    }

    /// The native host profile, validated at the run's first TLS use.
    pub fn configured() -> Result<Self, ConfiguredError> {
        crate::reactor::tls_settings()
    }
}

pub fn valid_protocols(protocols: &[impl AsRef<[u8]>], limit: usize) -> bool {
    protocols.len() <= limit
        && protocols.iter().enumerate().all(|(i, protocol)| {
            let protocol = protocol.as_ref();
            (1..=ALPN_NAME_MAX).contains(&protocol.len())
                && !protocols[..i].iter().any(|p| p.as_ref() == protocol)
        })
}

pub fn trust(tag: u8, pem: &[u8]) -> Option<(TlsTrust, Option<RootCertStore>)> {
    match tag {
        0 => Some((TlsTrust::System, None)),
        1 => {
            let mut store = RootCertStore::empty();
            for certificate in CertificateDer::pem_slice_iter(pem) {
                store.add(certificate.ok()?).ok()?;
            }
            if store.is_empty() {
                return None;
            }
            let digest = ring::digest::digest(&ring::digest::SHA256, pem);
            Some((
                TlsTrust::Roots(digest.as_ref().try_into().unwrap()),
                Some(store),
            ))
        }
        _ => None,
    }
}

pub fn peer_words(digest: [u8; 32]) -> [u64; 4] {
    let (words, _) = digest.as_chunks::<8>();
    std::array::from_fn(|i| u64::from_be_bytes(words[i]))
}

/// The largest Certificate message body `tls.connect` reads (TLS-9, check 2):
/// its unbuffered rustls client joins a handshake body of at most 0xffff
/// bytes. rustls's buffered connection, which `tls.connect` does not use,
/// caps its join buffer at 0xffff record bytes and so reads less.
pub const CHAIN_MESSAGE_MAX: usize = 65_535;

/// TLS-9 check 2: 1 to 8 entries, each exactly one DER `Certificate`
/// SEQUENCE with no trailing bytes, and a TLS 1.3 Certificate message body of
/// 4 + Σ(DER length + 5) bytes (RFC 8446 §4.4.2) within [`CHAIN_MESSAGE_MAX`].
/// Parse the outer fields only. The provider checks the leaf and its key.
pub fn valid_chain(chain: &[impl AsRef<[u8]>]) -> bool {
    (1..=8).contains(&chain.len())
        && chain
            .iter()
            .all(|entry| certificate_envelope(entry.as_ref()).is_ok())
        && 4 + chain
            .iter()
            .map(|entry| entry.as_ref().len() + 5)
            .sum::<usize>()
            <= CHAIN_MESSAGE_MAX
}

fn certificate_envelope(bytes: &[u8]) -> Result<(), sec1::der::Error> {
    let mut der = SliceReader::new(bytes)?;
    der.sequence(|fields| -> Result<(), sec1::der::Error> {
        let tbs = fields.decode::<AnyRef<'_>>()?;
        tbs.tag().assert_eq(Tag::Sequence)?;
        let algorithm = fields.decode::<AnyRef<'_>>()?;
        algorithm.tag().assert_eq(Tag::Sequence)?;
        fields.decode::<BitStringRef<'_>>()?;
        Ok(())
    })?;
    der.finish()
}

#[cfg(test)]
pub(crate) mod laws {
    use super::*;
    use crate::Pattern;

    /// A TLS verification name's owner predicate (the `net` decoder cohort,
    /// `ip::laws`). An accepted name reads back as itself, is the one name its
    /// exact pattern covers, and a DNS name already in that form is one
    /// `tls.hello` may hand out.
    pub(crate) fn name(bytes: &[u8]) -> Result<String, String> {
        let Some(name) = verification_name(bytes) else {
            let reason = match std::str::from_utf8(bytes) {
                Ok(_) => "name",
                Err(_) => "utf8",
            };
            return Err(reason.into());
        };
        let (kind, text) = match &name {
            Name::Ip(ip) => ("ip", ip.to_string()),
            Name::Dns(dns) => ("dns", dns.to_string()),
        };
        assert_eq!(
            verification_name(text.as_bytes()).as_ref(),
            Some(&name),
            "an accepted name does not read back"
        );
        assert!(Pattern::Exact(name.clone()).covers(&name));
        if kind == "dns" && text.as_bytes() == bytes {
            assert!(hello_name(bytes), "a verification name is no hello name");
        }
        Ok(format!("{kind}:{text}"))
    }
}
