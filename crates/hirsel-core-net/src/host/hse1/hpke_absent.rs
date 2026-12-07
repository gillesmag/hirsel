//! No HPKE provider exists on this host: an HSE1 key or wrap is a provider failure.
use super::{DEK_LEN, ENC_LEN, Recipient, WRAP_LEN};
use crate::key_wrap::KeyFailure;
use std::convert::Infallible;
use zeroize::Zeroizing;

const SEED_LEN: usize = 64;
const ENCAPS_LEN: usize = 32;
const ABSENT: KeyFailure = KeyFailure::Provider("HSE1 HPKE is not available on this host");

/// Never made on this host.
pub struct Opener(Infallible);

impl Opener {
    pub fn from_seed(_: &Zeroizing<[u8; SEED_LEN]>) -> Result<Self, KeyFailure> {
        Err(ABSENT)
    }

    pub fn recipient(&self) -> &Recipient {
        match self.0 {}
    }

    pub(super) fn unwrap_into(
        &self,
        _: &[u8; ENC_LEN],
        _: &[u8; WRAP_LEN],
        _: &[u8],
        _: &[u8],
        _: &mut Zeroizing<[u8; DEK_LEN]>,
    ) -> Result<(), KeyFailure> {
        match self.0 {}
    }
}

pub(super) fn wrap(
    _: &Recipient,
    _: &[u8; DEK_LEN],
    _: &[u8],
    _: &[u8],
    _: &[u8; ENCAPS_LEN],
) -> Result<([u8; ENC_LEN], [u8; WRAP_LEN]), KeyFailure> {
    Err(ABSENT)
}
