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
/// Label set of the host's DNS provider credentials that are AWS-style key pairs: the
/// number is the provider's position as in `EDGE_DNS`, the policy is `kdf` and the bytes
/// are one credential document (`AccessKeyId`, `SecretAccessKey`, empty `Token`,
/// `Expiration` `never`). The Runner holds each as a `Cred`, never as a public `Secret`.
pub const EDGE_DNS_CRED: u32 = 6;
/// Label set of a Store bucket helper's object store key pairs, as `EDGE_DNS_CRED` holds
/// them: number `BUCKET_READER` reads a Place's objects, `BUCKET_WRITER` writes the Bucket.
pub const BUCKET_TOOL_CRED: u32 = 7;
pub const BUCKET_READER: u32 = 0;
pub const BUCKET_WRITER: u32 = 1;

/// Whether only the Runner's private getters may read a set: never `runner.secret_rights()`.
pub fn private_set(set: u32) -> bool {
    matches!(set, FLEET_SEAT | EDGE_DNS_CRED | BUCKET_TOOL_CRED)
}

/// Whether the runtime holds each right of a set as a sealed `Cred`.
pub fn cred_set(set: u32) -> bool {
    matches!(set, EDGE_DNS_CRED | BUCKET_TOOL_CRED)
}

/// Why a member cannot enter a credential document: the runtime's reader takes each
/// member's bytes as they stand, so a member is printable ASCII without `"` or `\`.
pub fn credential_member_fault(member: &[u8]) -> Option<&'static str> {
    if !member.is_ascii() {
        Some("contains non-ASCII bytes")
    } else if member.iter().any(|&b| b < 0x20 || b == 0x7f) {
        Some("contains a control byte")
    } else if member.iter().any(|&b| b == b'"' || b == b'\\') {
        Some("contains a quote or backslash")
    } else {
        None
    }
}

/// The credential document a sealed `Cred` answers, built at its exact length so no
/// reallocation leaves a copy behind; `None` when a member has a fault.
/// `expiration` is RFC 3339, or `never` for a key with no session token.
pub fn credential_document(
    access_key_id: &[u8],
    secret_key: &[u8],
    token: &[u8],
    expiration: &[u8],
) -> Option<Zeroizing<Vec<u8>>> {
    let parts: [&[u8]; 9] = [
        br#"{"AccessKeyId":""#,
        access_key_id,
        br#"","SecretAccessKey":""#,
        secret_key,
        br#"","Token":""#,
        token,
        br#"","Expiration":""#,
        expiration,
        br#""}"#,
    ];
    if [access_key_id, secret_key, token, expiration]
        .iter()
        .any(|member| credential_member_fault(member).is_some())
    {
        return None;
    }
    let mut document = Zeroizing::new(Vec::with_capacity(parts.iter().map(|p| p.len()).sum()));
    for part in parts {
        document.extend_from_slice(part);
    }
    Some(document)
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
/// A dedicated streamed seat's workspace ceiling: the class line's `memory_bytes` as
/// decimal text, or `u64::MAX` for a group that states none. Its own process funds the
/// phases; a packed seat takes them from its pack host's pool instead.
pub const SEAT_WORKSPACE_CEILING: u32 = 14;
/// The local provider checked version protection and issued a Place-only opener.
pub const SEAT_PROTECTED_OPENER: u32 = 15;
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
pub use crate::host::{blocking_secret_rights_pipe as blocking_pipe, secret_rights_pipe as pipe};
