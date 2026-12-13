use super::{ALIGN, Key, LOCAL, padded};
use std::io;

pub(super) const MAC: u8 = 1;
const ED25519: u8 = 2;
#[cfg_attr(not(test), expect(dead_code, reason = "reserved for G-23"))]
pub(crate) const ML_DSA_87: u8 = 3;
pub(super) const AUTH_ENTRY: usize = 48;
const SIGNED: &[u8] = b"hirsel.pack.v2\0";

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Verifier<'a> {
    Ed25519(&'a [u8; 32]),
}

impl Verifier<'_> {
    pub(super) fn algorithm(self) -> u8 {
        match self {
            Self::Ed25519(_) => ED25519,
        }
    }

    pub(super) fn key_id(self) -> [u8; 32] {
        match self {
            Self::Ed25519(public) => *public,
        }
    }

    pub(super) fn verifies(self, root: &[u8; 32], signature: &[u8]) -> bool {
        match self {
            Self::Ed25519(public) => {
                hirsel_core_net::verify_ed25519(public, &signed_message(root), signature)
            }
        }
    }
}

pub(super) struct Authenticator<'a> {
    pub(super) algorithm: u8,
    pub(super) key_id: [u8; 32],
    pub(super) bytes: &'a [u8],
}

pub(super) fn authenticators(auth: &[u8]) -> Option<Vec<Authenticator<'_>>> {
    let fixed = auth.get(..8)?;
    let count = u32::from_le_bytes(fixed[..4].try_into().unwrap());
    if count == 0 || fixed[4..] != [0; 4] {
        return None;
    }
    let mut at: usize = 8;
    let mut entries: Vec<Authenticator<'_>> = Vec::new();
    for _ in 0..count {
        let fixed = auth.get(at..at.checked_add(AUTH_ENTRY)?)?;
        let len = u32::from_le_bytes(fixed[40..44].try_into().unwrap()) as usize;
        if fixed[1..8] != [0; 7] || fixed[44..48] != [0; 4] {
            return None;
        }
        let start = at + AUTH_ENTRY;
        let end = start.checked_add(len)?;
        let next = start.checked_add(padded(len) as usize)?;
        if auth.get(end..next)?.iter().any(|&byte| byte != 0) {
            return None;
        }
        let entry = Authenticator {
            algorithm: fixed[0],
            key_id: fixed[8..40].try_into().unwrap(),
            bytes: &auth[start..end],
        };
        if entries
            .last()
            .is_some_and(|last| (last.algorithm, last.key_id) >= (entry.algorithm, entry.key_id))
        {
            return None;
        }
        entries.push(entry);
        at = next;
    }
    (at == auth.len()).then_some(entries)
}

pub(super) fn auth_section(mut entries: Vec<(u8, [u8; 32], Vec<u8>)>) -> io::Result<Vec<u8>> {
    entries.sort_by_key(|entry| (entry.0, entry.1));
    if entries.is_empty()
        || entries
            .windows(2)
            .any(|pair| (pair[0].0, pair[0].1) == (pair[1].0, pair[1].1))
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "a pack carries at least one authenticator, at most one per key",
        ));
    }
    let mut auth = Vec::new();
    auth.extend_from_slice(&(entries.len() as u32).to_le_bytes());
    auth.extend_from_slice(&[0; 4]);
    for (algorithm, key_id, bytes) in entries {
        let len = u32::try_from(bytes.len()).map_err(|_| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "an authenticator is at most 4 GiB",
            )
        })?;
        auth.push(algorithm);
        auth.extend_from_slice(&[0; 7]);
        auth.extend_from_slice(&key_id);
        auth.extend_from_slice(&len.to_le_bytes());
        auth.extend_from_slice(&[0; 4]);
        auth.extend_from_slice(&bytes);
        auth.resize(auth.len().next_multiple_of(ALIGN as usize), 0);
    }
    Ok(auth)
}

pub(crate) fn signed_message(root: &[u8; 32]) -> Vec<u8> {
    [SIGNED, &root[..]].concat()
}

pub struct Cosign<'a> {
    pub key: Verifier<'a>,
    pub sign: &'a dyn Fn(&[u8]) -> io::Result<Vec<u8>>,
}

pub enum Seal<'a> {
    Mac(&'a Key),
    Signed(&'a [Cosign<'a>]),
}

impl Seal<'_> {
    pub(super) fn auth(&self, root: &[u8; 32]) -> io::Result<Vec<u8>> {
        let entries = match self {
            Self::Mac(key) => vec![(MAC, LOCAL, key.sign(root).to_vec())],
            Self::Signed(cosigns) => cosigns
                .iter()
                .map(|cosign| {
                    let message = signed_message(root);
                    Ok((
                        cosign.key.algorithm(),
                        cosign.key.key_id(),
                        (cosign.sign)(&message)?,
                    ))
                })
                .collect::<io::Result<_>>()?,
        };
        auth_section(entries)
    }
}
