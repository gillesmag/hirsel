//! ML-DSA-65 (FIPS 204) over libcrux-ml-dsa's portable instantiation.
//!
//! Only the portable instantiation is called, so every CPU takes the same path
//! (SEM-8). It allocates nothing, which `mldsa65.verify`'s `noalloc` rests on.
//! The client's key-store signer derives and signs from a seed-form key (RFC 9881)
//! through the same backend.

use libcrux_ml_dsa::ml_dsa_65::{MLDSA65Signature, MLDSA65VerificationKey, portable};

/// A public key: `ρ` (32 bytes) then `t1` (1920 bytes).
const KEY_LEN: usize = 1952;
/// A signature: `c̃` (48 bytes), `z` (3200 bytes), then the hint (61 bytes).
const SIG_LEN: usize = 3309;

/// The public key `ML-DSA.KeyGen_internal` derives from the seed `ξ` (FIPS 204
/// Algorithm 6).
pub fn mldsa65_public(seed: &[u8; 32]) -> [u8; KEY_LEN] {
    *portable::generate_key_pair(*seed).verification_key.as_ref()
}

/// A hedged pure ML-DSA-65 signature of `msg` with an empty context (FIPS 204
/// Algorithm 2) by the key derived from `seed`, with `rnd` as its 32 random bytes.
/// `None` only when the backend's rejection loop gives up.
pub fn sign_mldsa65(seed: &[u8; 32], msg: &[u8], rnd: [u8; 32]) -> Option<[u8; SIG_LEN]> {
    let pair = portable::generate_key_pair(*seed);
    portable::sign(&pair.signing_key, msg, b"", rnd)
        .ok()
        .map(|sig| *sig.as_ref())
}

/// Verify a pure ML-DSA-65 signature of `msg` with an empty context (FIPS 204
/// Algorithm 3). A key or signature of any other length gives `false`.
pub fn verify_mldsa65(key: &[u8], msg: &[u8], sig: &[u8]) -> bool {
    let (Ok(key), Ok(sig)) = (
        <[u8; KEY_LEN]>::try_from(key),
        <[u8; SIG_LEN]>::try_from(sig),
    ) else {
        return false;
    };
    portable::verify(
        &MLDSA65VerificationKey::new(key),
        msg,
        b"",
        &MLDSA65Signature::new(sig),
    )
    .is_ok()
}

#[cfg(test)]
mod tests;
