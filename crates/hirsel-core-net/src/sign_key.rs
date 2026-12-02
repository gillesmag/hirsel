//! `secret.sign_key`, `secret.sign_key_from_seed` and `secret.public_key`
//! (TLS-5, signing keys) for every `SignAlg`. A generated key is a PKCS#8
//! document that `key_wrap::sign` loads.
use crate::{
    key_wrap::{self, KeyFailure, SignAlg},
    mldsa65, p256_key,
};
use zeroize::Zeroizing;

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

impl Generated {
    /// RFC 7468 PEM of the private PKCS#8 document, with 64 base64 characters per line.
    pub fn private_key_pem(&self) -> Zeroizing<String> {
        use base64ct::{Base64, Encoding as _};

        const BEGIN: &str = "-----BEGIN PRIVATE KEY-----\n";
        const END: &str = "-----END PRIVATE KEY-----\n";
        let encoded_len = Base64::encoded_len(&self.document);
        // Reserve the entire PEM before encoding so no allocation containing key bytes moves.
        let mut pem = Zeroizing::new(String::with_capacity(
            BEGIN.len() + encoded_len + encoded_len.div_ceil(64) + END.len(),
        ));
        pem.push_str(BEGIN);
        let mut line = Zeroizing::new([0u8; 64]);
        for chunk in self.document.chunks(48) {
            pem.push_str(Base64::encode(chunk, &mut line[..]).expect("48 bytes fit one PEM line"));
            pem.push('\n');
        }
        pem.push_str(END);
        pem
    }
}

/// The document size `sign_key` makes for `alg`. Hirsel generates no RSA
/// key: ring has no RSA key generation, so RS256 keys arrive sealed.
pub fn document_len(alg: SignAlg) -> Option<usize> {
    match alg {
        SignAlg::Ed25519 => Some(ED25519_DOCUMENT_LEN),
        SignAlg::P256 => Some(p256_key::DOCUMENT_LEN),
        SignAlg::MlDsa65 => Some(mldsa65::DOCUMENT_LEN),
        SignAlg::Rs256 => None,
    }
}

/// The public half's size for a key `sign_key` makes.
pub fn public_len(alg: SignAlg) -> Option<usize> {
    match alg {
        SignAlg::Ed25519 => Some(32),
        SignAlg::P256 => Some(p256_key::PUBLIC_LEN),
        SignAlg::MlDsa65 => Some(mldsa65::KEY_LEN),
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

fn mldsa65_key(seed: &[u8; 32]) -> Generated {
    Generated {
        document: mldsa65::document(seed),
        public: mldsa65::public(seed),
    }
}

/// The key whose whole secret is the 32-byte `seed` (TLS-5,
/// `sign_key_from_seed`): RFC 8032's secret key for Ed25519, FIPS 204's `ξ`
/// for ML-DSA-65. `Invalid` for any other length or algorithm.
pub fn from_seed(alg: SignAlg, seed: &[u8]) -> Result<Generated, KeyFailure> {
    let seed: &[u8; 32] = seed.try_into().map_err(|_| KeyFailure::Invalid)?;
    match alg {
        SignAlg::Ed25519 => ed25519(seed),
        SignAlg::MlDsa65 => Ok(mldsa65_key(seed)),
        SignAlg::P256 | SignAlg::Rs256 => Err(KeyFailure::Invalid),
    }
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
        SignAlg::MlDsa65 => {
            use ring::rand::SecureRandom;
            let mut seed = Zeroizing::new([0; 32]);
            ring::rand::SystemRandom::new()
                .fill(&mut seed[..])
                .map_err(|_| {
                    KeyFailure::Provider("secret.sign_key: ML-DSA-65 generation: ring Unspecified")
                })?;
            Ok(mldsa65_key(&seed))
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
/// the Ed25519 secret key or ML-DSA-65's `ξ`; P-256 draws scalar candidates.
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
        SignAlg::MlDsa65 => {
            let mut seed = Zeroizing::new([0; 32]);
            draw(&mut seed)?;
            Ok(mldsa65_key(&seed))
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
/// (RFC 8032), P-256's uncompressed SEC1 point, RS256's DER
/// `RSAPublicKey` (RFC 8017 A.1.1), which RS256 verifiers take, or
/// ML-DSA-65's 1952-byte `pkEncode(ρ, t1)` from a seed-form document.
pub fn public_key(alg: SignAlg, pkcs8: &[u8]) -> Result<Vec<u8>, KeyFailure> {
    match alg {
        SignAlg::Ed25519 => key_wrap::ed25519_public(pkcs8).map(|key| key.to_vec()),
        SignAlg::P256 => p256_key::public(pkcs8).map(|point| point.to_vec()),
        SignAlg::MlDsa65 => mldsa65::seed(pkcs8)
            .map(mldsa65::public)
            .ok_or(KeyFailure::Invalid),
        SignAlg::Rs256 => {
            let key =
                ring::signature::RsaKeyPair::from_pkcs8(pkcs8).map_err(|_| KeyFailure::Invalid)?;
            Ok(key.public().as_ref().to_vec())
        }
    }
}
