use super::super::Failure;
use super::ssh::{self, Reader};
use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};
use ring::rand::{SecureRandom, SystemRandom};
use ring::signature::{Ed25519KeyPair, KeyPair};
use serde_json::{Value, json};
use zeroize::Zeroizing;

pub(crate) enum Key {
    Ed25519(Ed25519KeyPair),
    OpenSsh(Ed25519KeyPair),
    MlDsa65 {
        seed: Box<Zeroizing<[u8; 32]>>,
        public: Vec<u8>,
    },
}

pub(crate) fn mldsa65_subject(public: &[u8]) -> Value {
    json!(["ml-dsa-65", BASE64.encode(public)])
}

impl Key {
    pub(in crate::registry_publish) fn mldsa65(seed: [u8; 32]) -> Self {
        Self::from_mldsa65_seed(&Zeroizing::new(seed))
    }

    fn from_mldsa65_seed(source: &[u8; 32]) -> Self {
        // Moving a signer between collection slots only moves the pointer to its seed.
        let mut seed = Box::new(Zeroizing::new([0; 32]));
        seed.copy_from_slice(source);
        let public = hirsel_core_net::mldsa65::public(&seed);
        Self::MlDsa65 { seed, public }
    }

    pub(crate) fn subject(&self) -> Value {
        match self {
            Self::Ed25519(pair) | Self::OpenSsh(pair) => {
                json!(["ed25519", BASE64.encode(pair.public_key().as_ref())])
            }
            Self::MlDsa65 { public, .. } => mldsa65_subject(public),
        }
    }

    pub(crate) fn sign(&self, namespace: &str, msg: &[u8]) -> Result<Vec<u8>, Failure> {
        match self {
            Self::Ed25519(pair) => Ok(pair.sign(msg).as_ref().to_vec()),
            Self::OpenSsh(pair) => {
                let public = ssh::ed25519_blob(pair.public_key().as_ref());
                let sig = pair.sign(&ssh::signed_data(namespace, msg));
                Ok(ssh::sshsig(
                    &public,
                    namespace,
                    &ssh::ed25519_signature(sig.as_ref()),
                ))
            }
            Self::MlDsa65 { seed, .. } => {
                let mut rnd = [0; 32];
                SystemRandom::new()
                    .fill(&mut rnd)
                    .map_err(|_| "the host has no randomness for ML-DSA-65 signing")?;
                let sig = hirsel_core_net::mldsa65::sign(seed, msg, rnd)
                    .ok_or("ML-DSA-65 signing gave up")?;
                Ok(sig)
            }
        }
    }
}

pub(crate) fn parse(text: &[u8], what: &str) -> Result<Key, Failure> {
    let text = std::str::from_utf8(text)
        .ok()
        .map(str::trim)
        .ok_or_else(|| format!("{what} is not a PEM private key"))?;
    if let Some(der) = pem(text, "PRIVATE KEY") {
        return pkcs8(&der).ok_or_else(|| {
            format!("{what} is neither an Ed25519 (RFC 8410) nor an ML-DSA-65 seed-only (RFC 9881) PKCS#8 key").into()
        });
    }
    if let Some(blob) = pem(text, "OPENSSH PRIVATE KEY") {
        return openssh(&blob, what);
    }
    Err(format!("{what} is not a PEM PKCS#8 or OpenSSH private key").into())
}

fn pem(text: &str, label: &str) -> Option<Zeroizing<Vec<u8>>> {
    let body = text
        .strip_prefix(&format!("-----BEGIN {label}-----"))?
        .strip_suffix(&format!("-----END {label}-----"))?;
    let mut compact = Zeroizing::new(String::with_capacity(body.len()));
    for part in body.split_ascii_whitespace() {
        compact.push_str(part);
    }
    let mut bytes = Zeroizing::new(Vec::new());
    BASE64.decode_vec(compact.as_bytes(), &mut bytes).ok()?;
    Some(bytes)
}

fn pkcs8(der: &[u8]) -> Option<Key> {
    if let Some(seed) = hirsel_core_net::mldsa65::seed(der) {
        return Some(Key::from_mldsa65_seed(seed));
    }
    Ed25519KeyPair::from_pkcs8_maybe_unchecked(der)
        .ok()
        .map(Key::Ed25519)
}

fn openssh(blob: &[u8], what: &str) -> Result<Key, Failure> {
    let malformed = || format!("{what} is a malformed OpenSSH private key");
    let mut r = Reader(
        blob.strip_prefix(b"openssh-key-v1\0")
            .ok_or_else(malformed)?,
    );
    let (cipher, kdf, _options) = (
        r.string().ok_or_else(malformed)?,
        r.string().ok_or_else(malformed)?,
        r.string().ok_or_else(malformed)?,
    );
    if cipher != b"none" || kdf != b"none" {
        return Err(format!(
            "{what} is passphrase-protected; load it into ssh-agent and pass --agent-key"
        )
        .into());
    }
    if r.u32() != Some(1) {
        return Err(malformed().into());
    }
    let public = r.string().ok_or_else(malformed)?;
    let mut private = Reader(r.string().filter(|_| r.done()).ok_or_else(malformed)?);
    let (check1, check2) = (private.u32(), private.u32());
    if check1.is_none() || check1 != check2 {
        return Err(malformed().into());
    }
    let kind = private.string().ok_or_else(malformed)?;
    if kind == ssh::SK_ED25519.as_bytes() {
        return Err(format!(
            "{what} is a security-key file, which signs only through ssh-agent; ssh-add it and pass --agent-key"
        )
        .into());
    }
    if kind != ssh::ED25519.as_bytes() {
        return Err(format!(
            "{what} holds a {} key; only Ed25519 keys sign registry intents",
            String::from_utf8_lossy(kind)
        )
        .into());
    }
    let key = private.string().filter(|key| key.len() == 32);
    let secret = private.string().filter(|secret| secret.len() == 64);
    let (Some(key), Some(secret)) = (key, secret) else {
        return Err(malformed().into());
    };
    if &secret[32..] != key || public != ssh::ed25519_blob(key) {
        return Err(malformed().into());
    }
    Ed25519KeyPair::from_seed_and_public_key(&secret[..32], key)
        .map(Key::OpenSsh)
        .map_err(|_| malformed().into())
}

pub(in crate::registry_publish) fn new_ed25519() -> Result<(Key, String), Failure> {
    let pkcs8 = Ed25519KeyPair::generate_pkcs8(&SystemRandom::new())
        .map_err(|_| "the host has no randomness for a CI key")?;
    let key = Ed25519KeyPair::from_pkcs8(pkcs8.as_ref())
        .map_err(|_| "could not load the generated CI key")?;
    let pem = format!(
        "-----BEGIN PRIVATE KEY-----\n{}\n-----END PRIVATE KEY-----\n",
        BASE64.encode(pkcs8.as_ref())
    );
    Ok((Key::Ed25519(key), pem))
}
