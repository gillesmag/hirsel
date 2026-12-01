//! ML-DSA-65 (FIPS 204) over libcrux-ml-dsa's portable instantiation.
//!
//! Only the portable instantiation is called, so every CPU takes the same path
//! (SEM-8). It allocates nothing, which `mldsa65.verify`'s `noalloc` rests on.

use libcrux_ml_dsa::ml_dsa_65::{MLDSA65Signature, MLDSA65VerificationKey, portable};

/// A public key: `ρ` (32 bytes) then `t1` (1920 bytes).
const KEY_LEN: usize = 1952;
/// A signature: `c̃` (48 bytes), `z` (3200 bytes), then the hint (61 bytes).
const SIG_LEN: usize = 3309;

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
