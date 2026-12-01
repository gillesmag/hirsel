//! ML-DSA-65 (FIPS 204) over libcrux-ml-dsa's portable instantiation.
//!
//! Only the portable instantiation is called, so every CPU takes the same path
//! (SEM-8). It allocates nothing, which `mldsa65.verify`'s `noalloc` rests on.
//! `secret` and the client's key-store signer both sign from RFC 9881's seed form
//! through `seed`, `public` and `sign` here.

use libcrux_ml_dsa::ml_dsa_65::{MLDSA65Signature, MLDSA65VerificationKey, portable};
use zeroize::Zeroizing;

/// A public key: `ρ` (32 bytes) then `t1` (1920 bytes).
pub const KEY_LEN: usize = 1952;
/// A signature: `c̃` (48 bytes), `z` (3200 bytes), then the hint (61 bytes).
pub const SIG_LEN: usize = 3309;
/// FIPS 204's expanded private key, which only lives inside one call.
const EXPANDED_LEN: usize = 4032;

/// RFC 9881's seed-only PKCS#8 v1 for `id-ml-dsa-65`, up to `ξ`: the only
/// document form TLS-5 takes for ML-DSA-65, so DER leaves it one encoding.
const SEED_PREFIX: [u8; 22] = [
    0x30, 0x34, 0x02, 0x01, 0x00, 0x30, 0x0b, 0x06, 0x09, 0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04,
    0x03, 0x12, 0x04, 0x22, 0x80, 0x20,
];
/// The seed-form document: the prefix then the 32 bytes of `ξ`.
pub const DOCUMENT_LEN: usize = SEED_PREFIX.len() + 32;

/// The seed-form document of `ξ`.
pub fn document(seed: &[u8; 32]) -> Zeroizing<Vec<u8>> {
    let mut document = Zeroizing::new(Vec::with_capacity(DOCUMENT_LEN));
    document.extend_from_slice(&SEED_PREFIX);
    document.extend_from_slice(seed);
    document
}

/// `ξ` of a seed-form document; `None` for every other byte string,
/// among them the expanded and both-forms encodings.
pub fn seed(document: &[u8]) -> Option<&[u8; 32]> {
    document.strip_prefix(&SEED_PREFIX)?.try_into().ok()
}

/// `ML-DSA.KeyGen_internal(ξ)`: the expanded private key, wiped on drop,
/// and the public key.
fn expand(seed: &[u8; 32]) -> (Zeroizing<Vec<u8>>, Vec<u8>) {
    let mut signing = Zeroizing::new(vec![0; EXPANDED_LEN]);
    let mut public = vec![0; KEY_LEN];
    portable::generate_key_pair_mut(
        *seed,
        signing.as_mut_slice().try_into().unwrap(),
        public.as_mut_slice().try_into().unwrap(),
    );
    (signing, public)
}

/// The public key `pkEncode(ρ, t1)` of `ξ`.
pub fn public(seed: &[u8; 32]) -> Vec<u8> {
    expand(seed).1
}

/// FIPS 204 Algorithm 2 with the empty context: `ML-DSA.Sign_internal(sk,
/// 00 00 ‖ msg, rnd)` with `sk` expanded from `ξ`. An all-zero `rnd` is the
/// deterministic variant. `None` only when libcrux's bounded rejection loop
/// runs out, which FIPS 204 puts below any practical probability.
pub fn sign(seed: &[u8; 32], msg: &[u8], rnd: [u8; 32]) -> Option<Vec<u8>> {
    let (signing, _) = expand(seed);
    let mut signature = vec![0; SIG_LEN];
    portable::sign_mut(
        signing.as_slice().try_into().unwrap(),
        msg,
        b"",
        rnd,
        signature.as_mut_slice().try_into().unwrap(),
    )
    .ok()?;
    Some(signature)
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
