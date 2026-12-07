//! The workspace-pinned AWS-LC implementation of the complete HPKE suite.
use super::{DEK_LEN, ENC_LEN, PUBLIC_KEY_LEN, Recipient, WRAP_LEN};
use crate::key_wrap::KeyFailure;
use aws_lc_sys as lc;
use std::ptr::NonNull;
use zeroize::Zeroizing;

#[cfg(test)]
mod tests;

const SEED_LEN: usize = 64;
/// FIPS 203 `ML-KEM.Encaps_internal`'s `m`.
const ENCAPS_LEN: usize = 32;

/// The private recipient key stays in the provider's cleansed allocation.
/// Only host custody can import the protected serialized ML-KEM key seed.
pub struct Opener {
    key: PrivateKey,
    recipient: Recipient,
}

impl Opener {
    pub fn from_seed(seed: &Zeroizing<[u8; SEED_LEN]>) -> Result<Self, KeyFailure> {
        let key = PrivateKey::from_seed(seed)?;
        let recipient = Recipient::from_public_bytes(&key.public()?)?;
        Ok(Self { key, recipient })
    }

    pub fn recipient(&self) -> &Recipient {
        &self.recipient
    }

    // Write directly into the caller's zeroizing owner to avoid a DEK copy on return.
    pub(super) fn unwrap_into(
        &self,
        enc: &[u8; ENC_LEN],
        wrapped: &[u8; WRAP_LEN],
        info: &[u8],
        aad: &[u8],
        dek: &mut Zeroizing<[u8; DEK_LEN]>,
    ) -> Result<(), KeyFailure> {
        let mut context = Context::receiver(&self.key, enc, info)?;
        context.open(wrapped, aad, dek.as_mut())
    }
}

pub(super) fn wrap(
    recipient: &Recipient,
    dek: &[u8; DEK_LEN],
    info: &[u8],
    aad: &[u8],
    encaps: &[u8; ENCAPS_LEN],
) -> Result<([u8; ENC_LEN], [u8; WRAP_LEN]), KeyFailure> {
    let (mut context, enc) = Context::sender(recipient, info, encaps)?;
    let mut wrapped = [0; WRAP_LEN];
    context.seal(dek, aad, &mut wrapped)?;
    Ok((enc, wrapped))
}

struct PrivateKey(NonNull<lc::EVP_HPKE_KEY>);

impl PrivateKey {
    fn from_seed(seed: &[u8; SEED_LEN]) -> Result<Self, KeyFailure> {
        lc::init();
        // SAFETY: new creates an initialized, uniquely owned provider key.
        let key = unsafe { lc::EVP_HPKE_KEY_new() };
        let key = Self(NonNull::new(key).ok_or(KeyFailure::Provider("HSE1 recipient key"))?);
        // SAFETY: key is live and initialized. The pinned KEM accepts a
        // 64-byte seed and copies it into the provider allocation.
        let ok = unsafe {
            lc::EVP_HPKE_KEY_init(
                key.0.as_ptr(),
                lc::EVP_hpke_mlkem1024(),
                seed.as_ptr(),
                seed.len(),
            )
        };
        checked(ok, KeyFailure::Provider("HSE1 recipient seed"))?;
        Ok(key)
    }

    fn public(&self) -> Result<[u8; PUBLIC_KEY_LEN], KeyFailure> {
        let mut bytes = [0; PUBLIC_KEY_LEN];
        let mut len = 0;
        // SAFETY: the initialized key is live, and the destination has the
        // reported capacity and is disjoint from the key and length output.
        let ok = unsafe {
            lc::EVP_HPKE_KEY_public_key(self.0.as_ptr(), bytes.as_mut_ptr(), &mut len, bytes.len())
        };
        checked(ok, KeyFailure::Provider("HSE1 public key"))?;
        exact(len, bytes.len())?;
        Ok(bytes)
    }
}

impl Drop for PrivateKey {
    fn drop(&mut self) {
        // SAFETY: only this owner frees the key created by EVP_HPKE_KEY_new.
        unsafe { lc::EVP_HPKE_KEY_free(self.0.as_ptr()) }
    }
}

struct Context(NonNull<lc::EVP_HPKE_CTX>);

impl Context {
    fn new() -> Result<Self, KeyFailure> {
        lc::init();
        // SAFETY: new creates a zeroed, uniquely owned HPKE context.
        let context = unsafe { lc::EVP_HPKE_CTX_new() };
        Ok(Self(
            NonNull::new(context).ok_or(KeyFailure::Provider("HSE1 HPKE context"))?,
        ))
    }

    /// AWS-LC names the seeded setup for testing. HSE1 takes the encapsulation
    /// randomness from the caller's draws (a host source, or a recording on replay), so
    /// the seed is the randomness itself and never a fixed value.
    fn sender(
        recipient: &Recipient,
        info: &[u8],
        encaps: &[u8; ENCAPS_LEN],
    ) -> Result<(Self, [u8; ENC_LEN]), KeyFailure> {
        let context = Self::new()?;
        let mut enc = [0; ENC_LEN];
        let mut len = 0;
        // SAFETY: the context is fresh and the suite pointers are AWS-LC
        // constants. Input slices and the disjoint output live through setup.
        let ok = unsafe {
            lc::EVP_HPKE_CTX_setup_sender_with_seed_for_testing(
                context.0.as_ptr(),
                enc.as_mut_ptr(),
                &mut len,
                enc.len(),
                lc::EVP_hpke_mlkem1024(),
                lc::EVP_hpke_hkdf_sha384(),
                lc::EVP_hpke_aes_256_gcm(),
                recipient.public.as_ptr(),
                recipient.public.len(),
                info.as_ptr(),
                info.len(),
                encaps.as_ptr(),
                encaps.len(),
            )
        };
        checked(ok, KeyFailure::Invalid)?;
        exact(len, enc.len())?;
        Ok((context, enc))
    }

    fn receiver(key: &PrivateKey, enc: &[u8; ENC_LEN], info: &[u8]) -> Result<Self, KeyFailure> {
        let context = Self::new()?;
        // SAFETY: the context is fresh, the key is initialized and both input
        // slices live through setup. The KDF and AEAD pointers are constants.
        let ok = unsafe {
            lc::EVP_HPKE_CTX_setup_recipient(
                context.0.as_ptr(),
                key.0.as_ptr(),
                lc::EVP_hpke_hkdf_sha384(),
                lc::EVP_hpke_aes_256_gcm(),
                enc.as_ptr(),
                enc.len(),
                info.as_ptr(),
                info.len(),
            )
        };
        checked(ok, KeyFailure::Tampered)?;
        Ok(context)
    }

    fn seal(&mut self, data: &[u8], aad: &[u8], out: &mut [u8]) -> Result<(), KeyFailure> {
        let mut len = 0;
        // SAFETY: the context is set up as a sender. The mutable output is
        // disjoint from the live input slices and from the length output.
        let ok = unsafe {
            lc::EVP_HPKE_CTX_seal(
                self.0.as_ptr(),
                out.as_mut_ptr(),
                &mut len,
                out.len(),
                data.as_ptr(),
                data.len(),
                aad.as_ptr(),
                aad.len(),
            )
        };
        checked(ok, KeyFailure::Provider("HSE1 HPKE seal"))?;
        exact(len, out.len())
    }

    fn open(&mut self, data: &[u8], aad: &[u8], out: &mut [u8]) -> Result<(), KeyFailure> {
        let mut len = 0;
        // SAFETY: the context is set up as a receiver. The mutable output is
        // disjoint from the live input slices and from the length output.
        let ok = unsafe {
            lc::EVP_HPKE_CTX_open(
                self.0.as_ptr(),
                out.as_mut_ptr(),
                &mut len,
                out.len(),
                data.as_ptr(),
                data.len(),
                aad.as_ptr(),
                aad.len(),
            )
        };
        checked(ok, KeyFailure::Tampered)?;
        exact(len, out.len())
    }
}

impl Drop for Context {
    fn drop(&mut self) {
        // SAFETY: this is the unique owner of a context created by new. After
        // AEAD cleanup, clear the remaining nonce and exporter before freeing
        // the zero-state context (where cleanup is documented as safe).
        unsafe {
            lc::EVP_HPKE_CTX_cleanup(self.0.as_ptr());
            lc::EVP_HPKE_CTX_zero(self.0.as_ptr());
            lc::EVP_HPKE_CTX_free(self.0.as_ptr());
        }
    }
}

fn checked(ok: i32, error: KeyFailure) -> Result<(), KeyFailure> {
    if ok == 1 {
        return Ok(());
    }
    // SAFETY: clear AWS-LC's thread-local error queue. No peer/provider
    // diagnostic is included in the custody result.
    unsafe { lc::ERR_clear_error() };
    Err(error)
}

fn exact(actual: usize, expected: usize) -> Result<(), KeyFailure> {
    (actual == expected)
        .then_some(())
        .ok_or(KeyFailure::Provider("HSE1 provider output width"))
}
