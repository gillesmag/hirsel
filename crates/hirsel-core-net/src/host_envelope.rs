//! Public-recipient envelopes for the launcher's sealed store. The existing X25519
//! agreement provider rejects non-contributory peers. secret.wrap supplies HKDF,
//! a fresh salt and authenticated encryption, and binds the recipient and purpose.
use crate::{
    key_agreement::{Group, KeyShare},
    key_wrap::{self, KeyFailure},
    tls_kdf::{self, TlsHash},
};
use hirsel_core_ids::hex;
use zeroize::Zeroizing;

pub type PrivateBytes = Zeroizing<Vec<u8>>;
pub type Key = [u8; 32];

pub fn fresh() -> Zeroizing<Key> {
    Zeroizing::new(key_wrap::salt())
}

fn share(seed: &[u8]) -> Result<(KeyShare, Key), KeyFailure> {
    let mut public = [0; 32];
    let share = KeyShare::from_draws(
        Group::X25519,
        |out| {
            *out = seed.try_into().map_err(|_| KeyFailure::Invalid)?;
            Ok::<(), KeyFailure>(())
        },
        &mut public,
    )?;
    Ok((share, public))
}

pub fn public(seed: &[u8]) -> Result<Key, KeyFailure> {
    Ok(share(seed)?.1)
}

pub fn derive(root: &[u8], purpose: &[u8]) -> PrivateBytes {
    let mut result = PrivateBytes::new(vec![0; 32]);
    tls_kdf::hkdf(
        TlsHash::Sha256,
        b"hirsel host seal v1",
        root,
        &[purpose],
        &mut result,
    )
    .expect("32-byte HKDF output");
    result
}

fn binding(purpose: &str, sender: &Key, recipient: &Key) -> String {
    format!(
        "hirsel recipient v1 {} {} {purpose}",
        hex::encode(sender),
        hex::encode(recipient)
    )
}

pub fn encrypt(recipient: &Key, purpose: &str, data: &[u8]) -> Result<Vec<u8>, KeyFailure> {
    let mut sender = [0; 32];
    let ephemeral = KeyShare::host(Group::X25519, &mut sender).map_err(|_| KeyFailure::Invalid)?;
    let kek = ephemeral.agree(recipient).ok_or(KeyFailure::Invalid)?;
    let mut envelope = sender.to_vec();
    envelope.extend(key_wrap::wrap_with_salt(
        &kek[..],
        &binding(purpose, &sender, recipient),
        data,
        false,
        key_wrap::salt(),
    )?);
    Ok(envelope)
}

pub fn decrypt(seed: &[u8], purpose: &str, envelope: &[u8]) -> Result<PrivateBytes, KeyFailure> {
    let (sender, blob) = envelope
        .split_first_chunk::<32>()
        .ok_or(KeyFailure::Tampered)?;
    let (private, recipient) = share(seed)?;
    let kek = private.agree(sender).ok_or(KeyFailure::Tampered)?;
    let mut plain = PrivateBytes::default();
    if key_wrap::unwrap_into(&kek[..], blob, &mut plain)? != binding(purpose, sender, &recipient) {
        return Err(KeyFailure::Tampered);
    }
    Ok(plain)
}
