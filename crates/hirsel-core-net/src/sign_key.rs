//! `secret.sign_key` and `secret.public_key` (TLS-8) for every `SignAlg`.
//! A generated key is a PKCS#8 document that `key_wrap::sign` loads.
use crate::{
    key_wrap::{self, KeyFailure, SignAlg},
    p256_key,
};
use zeroize::Zeroizing;

/// The longest public half `sign_key` writes: P-256's uncompressed point.
pub const PUBLIC_MAX: usize = p256_key::PUBLIC_LEN;

/// RFC 8410 PKCS#8 v1 for an Ed25519 seed, up to the 32 seed bytes.
const ED25519_PREFIX: [u8; 16] = [
    0x30, 0x2e, 0x02, 0x01, 0x00, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x04, 0x22, 0x04, 0x20,
];
const ED25519_DOCUMENT_LEN: usize = ED25519_PREFIX.len() + 32;

/// The document and public half of a generated key.
pub struct Generated {
    pub document: Zeroizing<Vec<u8>>,
    pub public: Vec<u8>,
}

/// The document size `sign_key` makes for `alg`. Hirsel generates no RSA
/// key: ring has no RSA key generation, so RS256 keys arrive sealed.
pub fn document_len(alg: SignAlg) -> Option<usize> {
    match alg {
        SignAlg::Ed25519 => Some(ED25519_DOCUMENT_LEN),
        SignAlg::P256 => Some(p256_key::DOCUMENT_LEN),
        SignAlg::Rs256 => None,
    }
}

/// The public half's size for a key `sign_key` makes.
pub fn public_len(alg: SignAlg) -> Option<usize> {
    match alg {
        SignAlg::Ed25519 => Some(32),
        SignAlg::P256 => Some(p256_key::PUBLIC_LEN),
        SignAlg::Rs256 => None,
    }
}

fn ed25519(seed: &[u8; 32]) -> Result<Generated, KeyFailure> {
    let mut document = Zeroizing::new(Vec::with_capacity(ED25519_DOCUMENT_LEN));
    document.extend_from_slice(&ED25519_PREFIX);
    document.extend_from_slice(seed);
    let public = key_wrap::ed25519_public(&document)?.to_vec();
    Ok(Generated { document, public })
}

/// A key for `alg` (not RS256) from the host's randomness.
pub fn generate_host(alg: SignAlg) -> Result<Generated, KeyFailure> {
    match alg {
        SignAlg::Ed25519 => {
            use ring::rand::SecureRandom;
            let mut seed = Zeroizing::new([0; 32]);
            ring::rand::SystemRandom::new()
                .fill(&mut seed[..])
                .map_err(|_| {
                    KeyFailure::Provider("secret.sign_key: Ed25519 generation: ring Unspecified")
                })?;
            ed25519(&seed)
        }
        SignAlg::P256 => {
            let mut point = [0; p256_key::PUBLIC_LEN];
            let document = p256_key::generate_host(&mut point)?;
            Ok(Generated {
                document: Zeroizing::new(document.to_vec()),
                public: point.to_vec(),
            })
        }
        SignAlg::Rs256 => Err(KeyFailure::Invalid),
    }
}

/// A key for `alg` (not RS256) from a virtual Random: one 32-byte draw is
/// the Ed25519 seed; P-256 draws scalar candidates.
pub fn generate_virtual<E>(
    alg: SignAlg,
    mut draw: impl FnMut(&mut [u8; 32]) -> Result<(), E>,
) -> Result<Generated, E> {
    match alg {
        SignAlg::Ed25519 => {
            let mut seed = Zeroizing::new([0; 32]);
            draw(&mut seed)?;
            Ok(ed25519(&seed).expect("every 32-byte seed is an Ed25519 key"))
        }
        SignAlg::P256 => {
            let mut point = [0; p256_key::PUBLIC_LEN];
            let document = p256_key::generate_virtual(draw, &mut point)?;
            Ok(Generated {
                document: Zeroizing::new(document.to_vec()),
                public: point.to_vec(),
            })
        }
        SignAlg::Rs256 => unreachable!("sign_key refuses RS256 before drawing"),
    }
}

/// The public half of the signing key `pkcs8`: Ed25519's raw 32 bytes
/// (RFC 8032), P-256's uncompressed SEC1 point, or RS256's DER
/// `RSAPublicKey` (RFC 8017 A.1.1), which RS256 verifiers take.
pub fn public_key(alg: SignAlg, pkcs8: &[u8]) -> Result<Vec<u8>, KeyFailure> {
    match alg {
        SignAlg::Ed25519 => key_wrap::ed25519_public(pkcs8).map(|key| key.to_vec()),
        SignAlg::P256 => p256_key::public(pkcs8).map(|point| point.to_vec()),
        SignAlg::Rs256 => {
            let key =
                ring::signature::RsaKeyPair::from_pkcs8(pkcs8).map_err(|_| KeyFailure::Invalid)?;
            Ok(key.public().as_ref().to_vec())
        }
    }
}
