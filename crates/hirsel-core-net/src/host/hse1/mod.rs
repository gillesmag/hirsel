//! HSE1 custody for trusted host code. The writer record, expected
//! object and recipient authority come from custody state outside the packet.

#![cfg(any(target_os = "linux", target_os = "macos"))]

use crate::{SecretPolicy, host_envelope::PrivateBytes, key_wrap::KeyFailure};
use ring::rand::{SecureRandom, SystemRandom};
use wire::{ChunkPlan, Parsed};
use zeroize::Zeroizing;

mod hpke;
mod range;
#[cfg(test)]
mod tests;
mod wire;

pub use hpke::Opener;
pub use range::{ExpectedRange, RangeBinding, RangeCommitment, open_range};

/// EnvelopeLevel5_1. Every recipient uses ML-KEM-1024 HPKE Base with
/// HKDF-SHA384 and AES-256-GCM. This is the only supported HSE1 suite.
pub const SUITE: u8 = 2;
pub const MAX_OPEN_FAILURES: u16 = 1024;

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

/// Commitments the independent writer record must authenticate together with
/// the object location. The recipient header digest covers R and its MAC.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Commitment {
    pub header: Digest,
    pub recipient_header: Digest,
    pub payload: Digest,
    pub generation: u64,
    pub epoch: u64,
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
pub struct OpenGrant<'a> {
    pub binding: ObjectBinding<'a>,
    pub epoch: u64,
    pub recipient: RecipientId,
    pub writer: &'a Commitment,
    pub requested_uses: &'a SecretPolicy,
}

/// Host-owned admission. Reserve durably under the immutable header digest
/// (one payload DEK generation), across replicas, restores and recipient epochs.
/// Authenticate and rate-limit callers before providing this authority.
pub trait OpenAttempts {
    fn reserve(&mut self, generation: Digest, limit: u16) -> Result<impl OpenAttempt, KeyFailure>;
}

/// A reservation remains charged after any failure or abandoned open.
pub trait OpenAttempt {
    /// Release the reservation after full authentication and before delivery.
    fn authenticated(self) -> Result<(), KeyFailure>;
}

pub struct Sealed {
    pub packet: Vec<u8>,
    pub commitment: Commitment,
}

/// A value owned by the authorized host sink. It has no guest or codec API.
pub struct Opened {
    value: PrivateBytes,
    policy: SecretPolicy,
}

impl Opened {
    pub fn into_custody(self) -> (PrivateBytes, SecretPolicy) {
        (self.value, self.policy)
    }
}

/// Seal once and stage the same packet for publication retries.
pub fn seal(
    grant: &SealGrant<'_>,
    recipients: &[&Recipient],
    plaintext: &[u8],
) -> Result<Sealed, KeyFailure> {
    let plan = ChunkPlan::new(plaintext.len()).ok_or(KeyFailure::Invalid)?;
    if !(1..=MAX_RECIPIENTS).contains(&recipients.len()) {
        return Err(KeyFailure::Invalid);
    }
    let mut recipients = recipients.to_vec();
    recipients.sort_unstable_by_key(|recipient| recipient.id);
    if recipients.windows(2).any(|pair| pair[0].id == pair[1].id)
        || !recipients
            .iter()
            .map(|recipient| recipient.id)
            .eq(grant.recipients.iter().copied())
    {
        return Err(KeyFailure::Denied);
    }
    let mut packet = wire::header_prefix(&grant.binding)?;
    let random = SystemRandom::new();
    let mut nonce = [0; 32];
    let mut dek = Zeroizing::new([0; DEK_LEN]);
    let failure = |_| KeyFailure::Provider("HSE1 random source");
    random.fill(&mut nonce).map_err(failure)?;
    random.fill(dek.as_mut()).map_err(failure)?;
    wire::finish_header(&mut packet, &nonce, plan);
    let header = wire::header_digest(&packet);
    let recipient_start = packet.len();
    packet
        .try_reserve_exact(wire::recipient_bytes(recipients.len()) + plan.wire_len())
        .map_err(|_| KeyFailure::Provider("HSE1 envelope memory"))?;
    packet.extend_from_slice(&grant.epoch.to_be_bytes());
    packet.extend_from_slice(&(recipients.len() as u16).to_be_bytes());
    for recipient in recipients {
        let (info, aad) = wire::wrap_binding(&header, &recipient.id, grant.epoch);
        let (enc, wrapped) = hpke::wrap(recipient, &dek, &info, &aad)?;
        packet.extend_from_slice(&recipient.id);
        wire::write_vec(&mut packet, &enc);
        wire::write_vec(&mut packet, &wrapped);
    }
    let tag = wire::header_tag(&dek, &header, &packet[recipient_start..]);
    packet.extend_from_slice(&tag);
    let payload_start = packet.len();
    plan.encrypt(&dek, &header, plaintext, &mut packet)?;
    let commitment = wire::commitment(
        header,
        &packet[recipient_start..payload_start],
        &packet[payload_start..],
        grant.binding.generation,
        grant.epoch,
    );
    Ok(Sealed { packet, commitment })
}

/// Authorize the exact packet and reserve an attempt before using the private
/// key. A partially authenticated payload stays in zeroizing host memory.
pub fn open(
    grant: &OpenGrant<'_>,
    key: &Opener,
    packet: &[u8],
    attempts: &mut impl OpenAttempts,
) -> Result<Opened, KeyFailure> {
    if grant.recipient != key.recipient().id
        || !grant.requested_uses.within(grant.binding.use_ceiling)
    {
        return Err(KeyFailure::Denied);
    }
    let (parsed, payload) = Parsed::read(packet, &grant.binding, grant.epoch, &grant.recipient)
        .ok_or(KeyFailure::Tampered)?;
    if payload.len() != parsed.plan.wire_len() {
        return Err(KeyFailure::Tampered);
    }
    let commitment = wire::commitment(
        parsed.header,
        parsed.authenticated_header,
        payload,
        grant.binding.generation,
        grant.epoch,
    );
    if commitment != *grant.writer {
        return Err(KeyFailure::Denied);
    }
    let attempt = attempts.reserve(parsed.header, MAX_OPEN_FAILURES)?;
    let dek = unwrap_dek(&parsed, key, &grant.recipient, grant.epoch)?;
    let value = parsed.plan.decrypt(&dek, &parsed.header, payload)?;
    attempt.authenticated()?;
    Ok(Opened {
        value,
        policy: grant.requested_uses.clone(),
    })
}

fn unwrap_dek(
    parsed: &Parsed<'_>,
    key: &Opener,
    recipient: &RecipientId,
    epoch: u64,
) -> Result<Zeroizing<[u8; DEK_LEN]>, KeyFailure> {
    let (info, aad) = wire::wrap_binding(&parsed.header, recipient, epoch);
    let mut dek = Zeroizing::new([0; DEK_LEN]);
    key.unwrap_into(parsed.enc, parsed.wrapped, &info, &aad, &mut dek)?;
    if !wire::valid_header_tag(&dek, &parsed.header, parsed.recipients, parsed.tag) {
        return Err(KeyFailure::Tampered);
    }
    Ok(dek)
}
