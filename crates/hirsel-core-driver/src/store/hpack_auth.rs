//! A pack's `AUTH` section: the entries `(algorithm, key id, authenticator)`
//! that vouch for its root, a store's Mac or every co-signer's signature.
use super::{ALIGN, Key, LOCAL, padded};
use std::io;

/// Authenticator 1: HMAC-SHA256 of the root under the store key.
pub(super) const MAC: u8 = 1;
/// Authenticator 2: an Ed25519 signature over `SIGNED ‖ root`.
const ED25519: u8 = 2;
/// Authenticator 3: an ML-DSA-87 signature over `SIGNED ‖ root`. Reserved
/// for G-23: no reader takes it yet.
#[cfg_attr(not(test), expect(dead_code, reason = "reserved for G-23"))]
pub(crate) const ML_DSA_87: u8 = 3;
/// An `AUTH` entry's fixed part: algorithm, key id and length.
pub(super) const AUTH_ENTRY: usize = 48;
/// The domain a signed pack's signature covers before its root.
const SIGNED: &[u8] = b"hirsel.pack.v2\0";

/// A public key that may sign a depot pack, named in `AUTH` by its
/// algorithm and key id. ML-DSA-87 has no verifier until G-23 adds one, so
/// no reader requires it and every pack carrying it is refused.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Verifier<'a> {
    Ed25519(&'a [u8; 32]),
}

impl Verifier<'_> {
    pub(super) fn algorithm(self) -> u8 {
        match self {
            Self::Ed25519(_) => ED25519,
        }
    }

    /// The key id `AUTH` names it by: an Ed25519 key is its own id.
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

/// One `AUTH` entry: its algorithm, key id and authenticator.
pub(super) struct Authenticator<'a> {
    pub(super) algorithm: u8,
    pub(super) key_id: [u8; 32],
    pub(super) bytes: &'a [u8],
}

/// The entries of an `AUTH` section, or `None` unless it is canonical: at
/// least one entry, strictly sorted by algorithm then key id, zero padding,
/// and no byte after the last entry.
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

/// Encode `entries`, sorted here, as an `AUTH` section.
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

/// What a signed pack's signature covers.
pub(crate) fn signed_message(root: &[u8; 32]) -> Vec<u8> {
    [SIGNED, &root[..]].concat()
}

/// One key's signature on a pack being written: the key, and how to sign
/// `signed_message(root)` with it.
pub(crate) struct Cosign<'a> {
    pub(crate) key: Verifier<'a>,
    pub(crate) sign: &'a dyn Fn(&[u8]) -> io::Result<Vec<u8>>,
}

/// How a pack being written is sealed: under this store's key, or by each
/// listed key's signature over `signed_message(root)`.
pub(crate) enum Seal<'a> {
    Mac(&'a Key),
    Signed(&'a [Cosign<'a>]),
}

impl Seal<'_> {
    /// The `AUTH` section vouching for `root`.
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
