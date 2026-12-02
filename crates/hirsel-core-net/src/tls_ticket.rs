//! Fleet TLS tickets. A fresh salt derives one AEAD key per ticket. The
//! protocol, scope, key name and PSK hash are authenticated before delivery.
use crate::{SecretPolicy, SecretUse, key_wrap, secret_kdf::Wiped};
use ring::{aead, digest, hkdf};
use zeroize::Zeroizing;

const SALT: usize = 32;
const HEADER: usize = 16 + 1 + SALT;
pub const OVERHEAD: usize = HEADER + 16;
pub const SERVER: u8 = 0;

pub fn mint() -> Zeroizing<Vec<u8>> {
    use ring::rand::{SecureRandom, SystemRandom};
    let mut key = Zeroizing::new(vec![0; 32]);
    SystemRandom::new()
        .fill(&mut key)
        .expect("the OS random source");
    key
}

pub fn key_name(key: &[u8]) -> [u8; 16] {
    digest::digest(&digest::SHA256, key).as_ref()[..16]
        .try_into()
        .unwrap()
}

pub fn psk_size(policy: &SecretPolicy) -> Option<usize> {
    let uses = policy.uses();
    if uses.permits(SecretUse::TLS_PSK_SHA256) {
        Some(32)
    } else if uses.permits(SecretUse::TLS_PSK_SHA384) {
        Some(48)
    } else {
        None
    }
}

pub fn psk_policy(size: usize) -> Option<SecretPolicy> {
    SecretPolicy::parse(match size {
        32 => "tls_psk(sha256)",
        48 => "tls_psk(sha384)",
        _ => return None,
    })
}

pub fn parts(ticket: &[u8]) -> Option<(usize, usize)> {
    let size = usize::from(*ticket.get(16)?);
    matches!(size, 32 | 48).then_some((size, ticket.len().checked_sub(OVERHEAD + size)?))
}

fn cipher(key: &[u8], salt: &[u8]) -> Wiped<aead::LessSafeKey> {
    let prk = Wiped::new(hkdf::Salt::new(hkdf::HKDF_SHA256, salt).extract(key));
    let derived = prk
        .get()
        .expand(&[b"hirsel tls ticket v1"], &aead::CHACHA20_POLY1305)
        .unwrap();
    Wiped::new(aead::LessSafeKey::new(aead::UnboundKey::from(derived)))
}

fn aad(header: &[u8], scope: &[u8]) -> aead::Aad<[u8; 32]> {
    let mut hash = digest::Context::new(&digest::SHA256);
    hash.update(header);
    hash.update(scope);
    aead::Aad::from(<[u8; 32]>::try_from(hash.finish().as_ref()).unwrap())
}

pub fn seal(key: &[u8], kind: u8, scope: &[u8], secret: &[u8], metadata: &[u8]) -> Option<Vec<u8>> {
    if key.len() != 32 {
        return None;
    }
    let salt = key_wrap::salt();
    let mut wire = Zeroizing::new(Vec::with_capacity(OVERHEAD + secret.len() + metadata.len()));
    wire.extend_from_slice(&key_name(key));
    wire.push(kind);
    wire.extend_from_slice(&salt);
    wire.extend_from_slice(secret);
    wire.extend_from_slice(metadata);
    let (header, body) = wire.split_at_mut(HEADER);
    let tag = cipher(key, &salt)
        .get()
        .seal_in_place_separate_tag(
            aead::Nonce::assume_unique_for_key([0; 12]),
            aad(header, scope),
            body,
        )
        .ok()?;
    wire.extend_from_slice(tag.as_ref());
    Some(std::mem::take(&mut *wire))
}

pub fn open(key: &[u8], kind: u8, scope: &[u8], ticket: &[u8]) -> Option<Zeroizing<Vec<u8>>> {
    let (header, sealed) = ticket.split_at_checked(HEADER)?;
    if key.len() != 32 || header[..16] != key_name(key) || header[16] != kind {
        return None;
    }
    let mut body = Zeroizing::new(sealed.to_vec());
    let len = cipher(key, &header[17..])
        .get()
        .open_in_place(
            aead::Nonce::assume_unique_for_key([0; 12]),
            aad(header, scope),
            &mut body,
        )
        .ok()?
        .len();
    body.truncate(len);
    Some(body)
}
