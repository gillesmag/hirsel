//! The secret rights of one process (docs/spec/launch.md "Secret rights"): the record both
//! ends agree on and the launcher's half. The launcher passes the read end of a pipe
//! and writes the rights as the child reads, so the bytes are in no
//! argument, environment value or file.
use std::io;
use zeroize::Zeroizing;

pub const VERSION: u8 = 1;
/// `PPID:FD`, set only for a child the launcher gave secret rights.
pub const SECRET_RIGHTS_ENV: &str = "HIRSEL_SECRET_RIGHTS";
/// The maximum encoded descriptor length.
pub const MAX_LEN: usize = 65536;

/// The value of `SECRET_RIGHTS_ENV` for a child started by `parent` with the descriptor at `fd`.
pub fn designation(parent: i32, fd: i32) -> String {
    format!("{parent}:{fd}")
}

/// One right: what the secret is for, the policy the runtime holds it under, and its bytes.
pub struct SecretRight {
    pub label: u64,
    pub policy: String,
    pub material: Zeroizing<Vec<u8>>,
}

/// The label of a numbered member of a set: the set in the high word.
pub const fn label(set: u32, number: u32) -> u64 {
    (set as u64) << 32 | number as u64
}

/// Label set of the host's edge KEK generations; the number is the generation.
pub const EDGE_KEK: u32 = 1;
/// Label set of the host's DNS provider credentials; the number is the provider's
/// position in `host.certs.dns`.
pub const EDGE_DNS: u32 = 2;
/// Private records held by the Runner for a Fleet seat.
pub const FLEET_SEAT: u32 = 3;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ArchiveRole {
    Write,
    Read,
    Expire,
    Inspect,
}

impl ArchiveRole {
    pub const ALL: [Self; 4] = [Self::Write, Self::Read, Self::Expire, Self::Inspect];

    pub const fn name(self) -> &'static str {
        match self {
            Self::Write => "fleet_archive_write",
            Self::Read => "fleet_archive_read",
            Self::Expire => "fleet_archive_expire",
            Self::Inspect => "fleet_archive_inspect",
        }
    }

    pub const fn set(self) -> u32 {
        match self {
            Self::Write => 7,
            Self::Read => 8,
            Self::Expire => 9,
            Self::Inspect => 11,
        }
    }
}

/// The codec ArchiveOpen chosen by the launcher.
pub const FLEET_ARCHIVE_OPEN: u32 = 10;
/// The founder's enrolled Bucket and expected owner on the Catalog inspection descriptor.
pub const ARCHIVE_INSPECTION_SCOPE: u32 = 0;

pub fn private_bucket_set(set: u32) -> bool {
    set == FLEET_SEAT
        || set == FLEET_ARCHIVE_OPEN
        || ArchiveRole::ALL.iter().any(|role| role.set() == set)
}
pub const SEAT_ENDPOINT: u32 = 0;
pub const SEAT_REGION: u32 = 1;
pub const SEAT_BUCKET: u32 = 2;
pub const SEAT_PREFIX: u32 = 3;
pub const SEAT_NET: u32 = 5;
pub const SEAT_CRED: u32 = 7;
pub const SEAT_CRED_MATERIAL: u32 = 9;
pub const SEAT_JOURNAL_DATA: u32 = 10;
pub const SEAT_JOURNAL_CONTROL: u32 = 11;
/// The exact encoded job on the installed eraser's private seat descriptor.
pub const SEAT_ERASE_JOB: u32 = 12;
/// The third descriptor of a streamed Fleet seat's journal slot right: the object link.
pub const SEAT_JOURNAL_OBJECT: u32 = 13;
pub const MAX_ERASE_JOB_BYTES: usize = 1024;
/// Entry grant indices, counted separately for each grant kind.
pub const ENTRY_SECRET: u32 = 4;
pub const ENTRY_CRED: u32 = 5;

pub type Encoded = Zeroizing<Vec<u8>>;

/// The descriptor: the version, then per right the label, the policy text under a `u16`
/// length and the bytes under a `u32` length, every integer little-endian.
pub fn encode(rights: &[SecretRight]) -> io::Result<Encoded> {
    let invalid = || io::Error::new(io::ErrorKind::InvalidInput, "secret rights do not fit");
    let mut out = Zeroizing::new(Vec::with_capacity(MAX_LEN));
    out.push(VERSION);
    for right in rights {
        let policy = u16::try_from(right.policy.len()).map_err(|_| invalid())?;
        let material = u32::try_from(right.material.len()).map_err(|_| invalid())?;
        if material == 0 || out.len() + 14 + right.policy.len() + right.material.len() > MAX_LEN {
            return Err(invalid());
        }
        out.extend_from_slice(&right.label.to_le_bytes());
        out.extend_from_slice(&policy.to_le_bytes());
        out.extend_from_slice(right.policy.as_bytes());
        out.extend_from_slice(&material.to_le_bytes());
        out.extend_from_slice(&right.material);
    }
    Ok(out)
}

/// Every right of a whole descriptor, or none when any byte of it is not a record.
pub fn decode(mut bytes: &[u8]) -> Option<Vec<SecretRight>> {
    fn take<'a>(bytes: &mut &'a [u8], len: usize) -> Option<&'a [u8]> {
        let (head, rest) = bytes.split_at_checked(len)?;
        *bytes = rest;
        Some(head)
    }
    if take(&mut bytes, 1)? != [VERSION] {
        return None;
    }
    let mut rights = Vec::new();
    while !bytes.is_empty() {
        let label = u64::from_le_bytes(take(&mut bytes, 8)?.try_into().ok()?);
        let len = u16::from_le_bytes(take(&mut bytes, 2)?.try_into().ok()?);
        let policy = std::str::from_utf8(take(&mut bytes, len.into())?).ok()?;
        let len = u32::from_le_bytes(take(&mut bytes, 4)?.try_into().ok()?);
        let material = take(&mut bytes, usize::try_from(len).ok()?)?;
        if material.is_empty() {
            return None;
        }
        rights.push(SecretRight {
            label,
            policy: policy.to_owned(),
            material: Zeroizing::new(material.to_vec()),
        });
    }
    Some(rights)
}

#[cfg(unix)]
pub use crate::host::secret_rights_pipe as pipe;
