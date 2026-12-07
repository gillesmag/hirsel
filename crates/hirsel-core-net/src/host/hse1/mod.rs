//! HSE1 sealed objects (`docs/spec/core-crypto.md` "HSE1 sealed objects") for trusted
//! host code. The writer's commitment, the expected object and the recipient authority
//! come from custody state outside the object.

#![cfg(any(target_os = "linux", target_os = "macos"))]

use crate::{SecretPolicy, key_wrap::KeyFailure};
use ring::rand::{SecureRandom, SystemRandom};
use wire::ChunkPlan;
use zeroize::Zeroizing;

mod hpke;
mod open;
#[cfg(test)]
mod tests;
mod wire;

pub use hpke::Opener;
pub use open::Opening;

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

pub struct Sealed {
    pub packet: Vec<u8>,
    pub commitment: Commitment,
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
    let leaves = packet[payload_start..]
        .chunks(wire::CHUNK + crate::packet_cipher::TAG_LEN)
        .enumerate()
        .map(|(index, chunk)| wire::leaf(&header, index, chunk))
        .collect::<Vec<_>>();
    let commitment = Commitment {
        header,
        recipient_header: wire::sha384(&[&packet[recipient_start..payload_start]]),
        root: tree_root(&leaves),
    };
    Ok(Sealed { packet, commitment })
}

fn tree_root(leaves: &[Digest]) -> Digest {
    if let [leaf] = leaves {
        return *leaf;
    }
    let split = leaves.len().next_power_of_two() / 2;
    wire::node(&tree_root(&leaves[..split]), &tree_root(&leaves[split..]))
}
