//! Revision 1 hosted TLS receipts. The enclosing operation carries the
//! selected ALPN and the verified peer identity (or the unauthenticated
//! accept role). No key, ticket or handshake transcript is in this record.
use rustls::{CipherSuite, NamedGroup, ProtocolVersion};

pub const PUBLIC_WEB: u16 = 0x0100;
pub const BRIDGE_HYBRID: u16 = 0x0101;
pub const BRIDGE_MLKEM1024: u16 = 0x0102;

#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Authentication {
    SystemPkix = 1,
    PrivatePkix = 2,
    NoClientCertificate = 3,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(C)]
pub struct Negotiation {
    pub profile: u16,
    pub version: u16,
    pub group: u16,
    pub cipher: u16,
    pub authentication: u8,
    pub flags: u8,
}

impl Negotiation {
    pub const SIZE: usize = 10;

    pub fn word(self) -> u64 {
        u64::from(self.version)
            | u64::from(self.group) << 16
            | u64::from(self.cipher) << 32
            | u64::from(self.authentication) << 48
            | u64::from(self.flags) << 56
    }

    pub fn encode(self) -> [u8; Self::SIZE] {
        let mut bytes = [0; Self::SIZE];
        bytes[..2].copy_from_slice(&self.profile.to_le_bytes());
        bytes[2..].copy_from_slice(&self.word().to_le_bytes());
        bytes
    }

    pub fn decode(bytes: &[u8]) -> Option<(Self, &[u8])> {
        let (header, rest) = bytes.split_first_chunk::<10>()?;
        let half = |at| u16::from_le_bytes([header[at], header[at + 1]]);
        Some((
            Self {
                profile: half(0),
                version: half(2),
                group: half(4),
                cipher: half(6),
                authentication: header[8],
                flags: header[9],
            },
            rest,
        ))
    }

    pub fn permits(self, profile: u16, auth: Authentication) -> bool {
        if self.profile != profile || self.authentication != auth as u8 || self.flags & !1 != 0 {
            return false;
        }
        let version = ProtocolVersion::from(self.version);
        let cipher = CipherSuite::from(self.cipher);
        let group = match profile {
            PUBLIC_WEB => {
                return matches!(version, ProtocolVersion::TLSv1_2 | ProtocolVersion::TLSv1_3)
                    && self.cipher != 0;
            }
            BRIDGE_HYBRID => NamedGroup::X25519MLKEM768,
            BRIDGE_MLKEM1024 => NamedGroup::MLKEM1024,
            _ => return false,
        };
        version == ProtocolVersion::TLSv1_3
            && NamedGroup::from(self.group) == group
            && cipher == CipherSuite::TLS13_AES_256_GCM_SHA384
            && self.flags == 0
    }
}

const _: () = assert!(size_of::<Negotiation>() == Negotiation::SIZE);

/// Only these four NetOp layouts reserve word 6 for the TLS profile code.
pub fn served_profile(words: &[u64]) -> u16 {
    match words[0] {
        6 | 27 | 28 | 30 => words[6] as u16,
        _ => 0,
    }
}

pub fn served_receipt<'a>(words: &[u64], staged: &'a [u8]) -> Option<(Negotiation, &'a [u8])> {
    let (receipt, name) = Negotiation::decode(staged)?;
    let auth = match words[0] {
        6 | 30 if words[4] != 0 => Authentication::SystemPkix,
        6 | 28 | 30 => Authentication::PrivatePkix,
        27 => Authentication::NoClientCertificate,
        _ => return None,
    };
    (receipt.permits(served_profile(words), auth) && (words[0] == 28 || name.is_empty()))
        .then_some((receipt, name))
}

/// Bytes a served handshake may stage before its reply.
pub fn served_room(words: &[u64]) -> u64 {
    let name = if words[0] == 28 { words[5] } else { 0 };
    name + if served_profile(words) != 0 {
        Negotiation::SIZE as u64
    } else {
        0
    }
}
