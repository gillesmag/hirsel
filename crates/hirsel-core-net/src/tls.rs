//! TLS-1 input validation shared by both provider call forms.

pub mod negotiation;

use crate::{Name, TlsTrust};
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

#[derive(Debug)]
pub enum ClientIdentity {
    SingleSan,
    Expected(Name),
}

impl ClientIdentity {
    /// Decode the private operands of the verified accept entry points.
    pub fn from_operands(mode: u8, text: &[u8]) -> Option<Self> {
        match mode {
            0 if text.is_empty() => Some(Self::SingleSan),
            1 => verification_name(text).map(Self::Expected),
            _ => None,
        }
    }

    pub fn expected_text(&self) -> String {
        match self {
            Self::SingleSan => String::new(),
            Self::Expected(name) => name.text(),
        }
    }

    /// Validate the name delivered by a served provider or tape.
    pub fn delivered_name(&self, bytes: &[u8]) -> Option<Name> {
        let name = verification_name(bytes)?;
        let matches = match self {
            Self::SingleSan => true,
            Self::Expected(expected) => expected == &name,
        };
        (matches && name.text().as_bytes() == bytes).then_some(name)
    }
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
pub const DEFAULT_ALPN_COUNT: usize = 16;
pub const RECORD: usize = 16 * 1024;
pub const HEADER: usize = 5;
pub const MAX_WIRE: usize = HEADER + RECORD + 2048;
pub const TLS13_WIRE: usize = HEADER + RECORD + 1 + 16;
pub const CONTROL_HEADROOM: usize = 64;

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
