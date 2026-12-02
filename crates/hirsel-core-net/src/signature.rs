use ring::signature;

#[derive(Clone, Copy)]
pub enum SignatureAlgorithm {
    Ed25519,
    P256Fixed,
    P256Der,
}

/// Verify a signature over the original message bytes.
pub fn verify_signature(algorithm: SignatureAlgorithm, key: &[u8], msg: &[u8], sig: &[u8]) -> bool {
    match algorithm {
        SignatureAlgorithm::Ed25519 => verify_ed25519(key, msg, sig),
        SignatureAlgorithm::P256Fixed => verify_p256_fixed(key, msg, sig),
        SignatureAlgorithm::P256Der => verify_p256_asn1(key, msg, sig),
    }
}

/// Verify an Ed25519 signature over the original message bytes. A key or `R` that is a weak
/// point is refused before ring's cofactorless check (docs/spec/core-crypto.md).
pub fn verify_ed25519(key: &[u8], msg: &[u8], sig: &[u8]) -> bool {
    key.len() == 32
        && sig.len() == 64
        && !ed25519_weak_point(key)
        && !ed25519_weak_point(&sig[..32])
        && signature::UnparsedPublicKey::new(&signature::ED25519, key)
            .verify(msg, sig)
            .is_ok()
}

/// The `y` coordinates below `p - 1` of the eight small-order points, little-endian.
const SMALL_ORDER_Y: [[u8; 32]; 4] = [
    [0; 32],
    [
        1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
        0, 0,
    ],
    [
        0x26, 0xe8, 0x95, 0x8f, 0xc2, 0xb2, 0x27, 0xb0, 0x45, 0xc3, 0xf4, 0x89, 0xf2, 0xef, 0x98,
        0xf0, 0xd5, 0xdf, 0xac, 0x05, 0xd3, 0xc6, 0x33, 0x39, 0xb1, 0x38, 0x02, 0x88, 0x6d, 0x53,
        0xfc, 0x05,
    ],
    [
        0xc7, 0x17, 0x6a, 0x70, 0x3d, 0x4d, 0xd8, 0x4f, 0xba, 0x3c, 0x0b, 0x76, 0x0d, 0x10, 0x67,
        0x0f, 0x2a, 0x20, 0x53, 0xfa, 0x2c, 0x39, 0xcc, 0xc6, 0x4e, 0xc7, 0xfd, 0x77, 0x92, 0xac,
        0x03, 0x7a,
    ],
];

/// Whether a 32-byte encoding has `y >= p - 1` or the `y` of a small-order point. `p - 1` has
/// order 2, and `y >= p` is noncanonical. Bit 255 holds the parity of `x`.
fn ed25519_weak_point(point: &[u8]) -> bool {
    let mut y = [0u8; 32];
    y.copy_from_slice(point);
    y[31] &= 0x7f;
    let high = y[0] >= 0xec && y[1..31].iter().all(|&b| b == 0xff) && y[31] == 0x7f;
    high || SMALL_ORDER_Y.contains(&y)
}

/// Verify a fixed-width P-256 ECDSA signature over the original message bytes.
pub fn verify_p256_fixed(key: &[u8], msg: &[u8], sig: &[u8]) -> bool {
    signature::UnparsedPublicKey::new(&signature::ECDSA_P256_SHA256_FIXED, key)
        .verify(msg, sig)
        .is_ok()
}

/// Verify an ASN.1 DER P-256 ECDSA signature over the original message bytes.
pub fn verify_p256_asn1(key: &[u8], msg: &[u8], sig: &[u8]) -> bool {
    signature::UnparsedPublicKey::new(&signature::ECDSA_P256_SHA256_ASN1, key)
        .verify(msg, sig)
        .is_ok()
}

/// Verify a fixed-width P-384 ECDSA signature over the original message bytes.
pub fn verify_p384_fixed(key: &[u8], msg: &[u8], sig: &[u8]) -> bool {
    signature::UnparsedPublicKey::new(&signature::ECDSA_P384_SHA384_FIXED, key)
        .verify(msg, sig)
        .is_ok()
}

/// Verify an ASN.1 DER P-384 ECDSA signature over the original message bytes.
pub fn verify_p384_asn1(key: &[u8], msg: &[u8], sig: &[u8]) -> bool {
    signature::UnparsedPublicKey::new(&signature::ECDSA_P384_SHA384_ASN1, key)
        .verify(msg, sig)
        .is_ok()
}

/// Verify an RSA PKCS#1 v1.5 SHA-256 signature with unsigned big-endian key components.
pub fn verify_rsa_pkcs1_sha256(n: &[u8], e: &[u8], msg: &[u8], sig: &[u8]) -> bool {
    rsa_key(n, e)
        .verify(&signature::RSA_PKCS1_2048_8192_SHA256, msg, sig)
        .is_ok()
}

/// Verify an RSA-PSS SHA-256 signature with a 32-byte salt.
pub fn verify_rsa_pss_sha256(n: &[u8], e: &[u8], msg: &[u8], sig: &[u8]) -> bool {
    rsa_key(n, e)
        .verify(&signature::RSA_PSS_2048_8192_SHA256, msg, sig)
        .is_ok()
}

fn rsa_key<'a>(n: &'a [u8], e: &'a [u8]) -> signature::RsaPublicKeyComponents<&'a [u8]> {
    fn strip_zeroes(bytes: &[u8]) -> &[u8] {
        let first = bytes
            .iter()
            .position(|&byte| byte != 0)
            .unwrap_or(bytes.len());
        &bytes[first..]
    }
    signature::RsaPublicKeyComponents {
        n: strip_zeroes(n),
        e: strip_zeroes(e),
    }
}
