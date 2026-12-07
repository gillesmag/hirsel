//! HSE1 sealed objects (`docs/spec/core-crypto.md` "HSE1 sealed objects") for trusted
//! host code. The writer's commitment, the expected object and the recipient authority
//! come from custody state outside the object.

use crate::{SecretPolicy, key_wrap::KeyFailure};

mod fields;
// HPKE is EVP_HPKE's, which only the Linux and macOS builds of AWS-LC carry.
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod hpke;
#[cfg(not(any(target_os = "linux", target_os = "macos")))]
#[path = "hpke_absent.rs"]
mod hpke;
mod open;
mod seal;
#[cfg(test)]
mod tests;
mod wire;

pub use fields::{Fields, fill_host_random, parse_recipients, seal_from_draws};
pub use hpke::Opener;
pub use open::Opening;
pub use seal::{Draws, Sealer};

/// EnvelopeLevel5_1. Every recipient uses ML-KEM-1024 HPKE Base with
/// HKDF-SHA384 and AES-256-GCM. This is the only supported HSE1 suite.
pub const SUITE: u8 = 2;

pub type Digest = [u8; 48];
pub type RecipientId = Digest;

const PUBLIC_KEY_LEN: usize = 1568;
const ENC_LEN: usize = 1568;
const DEK_LEN: usize = 32;
const WRAP_LEN: usize = 48;
const MAX_RECIPIENTS: usize = 64;

#[derive(Clone, Copy)]
#[repr(u8)]
pub enum Purpose {
    HostRecovery = 1,
    VaultValue = 2,
    BucketGrant = 3,
    EdgeTicket = 4,
    BackupChunkSet = 5,
    Checkpoint = 6,
}

/// The exact object and use ceiling authorized by the host. Identifiers are
/// opaque bytes. The encoding exposes them, so use opaque IDs for private names.
#[derive(Clone, Copy)]
pub struct ObjectBinding<'a> {
    pub deployment: &'a [u8],
    pub tenant: &'a [u8],
    pub namespace: &'a [u8],
    pub object: &'a [u8],
    pub purpose: Purpose,
    pub generation: u64,
    pub use_ceiling: &'a SecretPolicy,
}

impl ObjectBinding<'_> {
    /// The length of this object's H, or `Invalid` for an identifier over 255 bytes or a
    /// use ceiling that does not encode.
    pub fn header_len(&self) -> Result<usize, KeyFailure> {
        Ok(wire::header_prefix(self)?.len() + wire::HEADER_TAIL)
    }

    /// The length of H ‖ R ‖ MAC sealed to `recipients` recipients.
    pub fn headers_len(&self, recipients: usize) -> Result<usize, KeyFailure> {
        Ok(self.header_len()? + wire::recipient_bytes(recipients))
    }

    /// The plaintext length that `headers` states for this object, its H's last field.
    /// Only headers an `Opening` accepted state it truly.
    pub fn stated_len(&self, headers: &[u8]) -> Option<u64> {
        let end = self.header_len().ok()?;
        let field = headers.get(end.checked_sub(8)?..end)?;
        Some(u64::from_be_bytes(field.try_into().ok()?))
    }
}

/// The plaintext length of chunk `index` of an object of `len` bytes, or `None` when
/// `len` is over the limit or the object has no chunk `index`.
pub fn chunk_len(len: u64, index: u64) -> Option<usize> {
    let plan = wire::ChunkPlan::new(usize::try_from(len).ok()?)?;
    plan.chunk_len(usize::try_from(index).ok()?)
}

/// Public key material carries no authorization to receive an object.
pub struct Recipient {
    id: RecipientId,
    public: [u8; PUBLIC_KEY_LEN],
}

impl Recipient {
    /// Import the fixed-width suite-2 key. HPKE checks the FIPS 203 modulus
    /// encoding at sender setup, before any envelope can be published.
    pub fn from_public_bytes(public: &[u8]) -> Result<Self, KeyFailure> {
        let public: [u8; PUBLIC_KEY_LEN] = public.try_into().map_err(|_| KeyFailure::Invalid)?;
        let id = wire::sha384(&[
            b"hirsel recipient v1",
            &[SUITE],
            &(PUBLIC_KEY_LEN as u32).to_be_bytes(),
            &public,
        ]);
        Ok(Self { id, public })
    }

    pub fn id(&self) -> RecipientId {
        self.id
    }

    pub fn public_bytes(&self) -> &[u8; PUBLIC_KEY_LEN] {
        &self.public
    }
}

/// What a writer signs for an object: D, which covers every header field and the
/// length; the recipient digest S(R ‖ MAC), which covers the epoch; and the root of the
/// payload tree, which covers every sealed chunk at its index.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Commitment {
    pub header: Digest,
    pub recipient_header: Digest,
    pub root: Digest,
}

/// Construct in the trusted host only, after validating writer authority and
/// the full list of role-bound recipients for this object and epoch. Supply
/// their IDs in strictly increasing order.
pub struct SealGrant<'a> {
    pub binding: ObjectBinding<'a>,
    pub epoch: u64,
    pub recipients: &'a [RecipientId],
}

/// Construct from trusted current state or explicitly authorized historical
/// state. `writer` must come from a separately authenticated writer record
/// for the expected location and role. `requested_uses` is the use restriction
/// already granted to the caller at the expected sink.
#[derive(Clone, Copy)]
pub struct OpenGrant<'a> {
    pub binding: ObjectBinding<'a>,
    pub epoch: u64,
    pub writer: &'a Commitment,
    pub requested_uses: &'a SecretPolicy,
}
