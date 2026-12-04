//! A range is a single aligned HSE1 plaintext chunk, including a short final chunk.
//! The writer authenticates its descriptor independently of the HSE1 packet.

use super::{
    Digest, MAX_OPEN_FAILURES, ObjectBinding, OpenAttempt, OpenAttempts, Opened, Opener,
    wire::{self, CHUNK, Parsed},
};
use crate::{SecretPolicy, key_wrap::KeyFailure, packet_cipher::TAG_LEN};
use subtle::ConstantTimeEq;

/// The exact location and plaintext interval selected by the host.
#[derive(Clone, Copy)]
pub struct RangeBinding<'a> {
    pub store_id: (u64, u64),
    pub attachment: &'a [u8],
    pub sequence: u64,
    pub object: ObjectBinding<'a>,
    pub epoch: u64,
    pub offset: u64,
    pub length: u32,
}

/// Commitments from the writer's range record. Both headers are covered,
/// including the recipient MAC, and the payload root covers ciphertext and tags.
#[derive(Clone, Copy)]
pub struct RangeCommitment {
    pub header: Digest,
    pub recipient_header: Digest,
    pub payload_root: Digest,
}

impl RangeCommitment {
    /// Digest for the independent writer record. All integers use big endian.
    pub fn descriptor_digest(&self, binding: &RangeBinding<'_>) -> Result<Digest, KeyFailure> {
        let prefix = wire::header_prefix(&binding.object)?;
        Ok(wire::sha384(&[
            b"hirsel HSE1 range descriptor v1",
            &binding.store_id.0.to_be_bytes(),
            &binding.store_id.1.to_be_bytes(),
            &(binding.attachment.len() as u64).to_be_bytes(),
            binding.attachment,
            &binding.sequence.to_be_bytes(),
            &prefix,
            &binding.epoch.to_be_bytes(),
            &binding.offset.to_be_bytes(),
            &binding.length.to_be_bytes(),
            &self.header,
            &self.recipient_header,
            &self.payload_root,
        ]))
    }
}

/// A range authorized by the host's trusted writer state.
pub struct ExpectedRange<'a> {
    binding: RangeBinding<'a>,
    commitment: RangeCommitment,
}

impl<'a> ExpectedRange<'a> {
    /// `writer_digest` must come from the separately authenticated writer record
    /// for the expected current state or an explicitly authorized historical state.
    pub fn authenticate(
        binding: RangeBinding<'a>,
        commitment: RangeCommitment,
        writer_digest: &Digest,
    ) -> Result<Self, KeyFailure> {
        if !bool::from(commitment.descriptor_digest(&binding)?.ct_eq(writer_digest)) {
            return Err(KeyFailure::Denied);
        }
        Ok(Self {
            binding,
            commitment,
        })
    }
}

/// Open one chunk into private host custody. `headers` is the HSE1 prefix through
/// the recipient MAC. `chunk` is the selected ciphertext followed by its tag.
/// `proof` contains SHA-384 siblings, leaf first. The tree splits at the largest
/// power of two smaller than its size. Leaves hash a zero byte, the immutable
/// header digest, the big-endian u64 chunk index, and the full ciphertext with
/// tag. Internal nodes hash a one byte followed by the left and right digests.
/// The host must authorize the recipient key and requested uses at the sink.
pub fn open_range(
    expected: &ExpectedRange<'_>,
    key: &Opener,
    requested_uses: &SecretPolicy,
    headers: &[u8],
    chunk: &[u8],
    proof: &[Digest],
    attempts: &mut impl OpenAttempts,
) -> Result<Opened, KeyFailure> {
    let binding = &expected.binding;
    if !requested_uses.within(binding.object.use_ceiling) {
        return Err(KeyFailure::Denied);
    }
    let recipient = key.recipient().id;
    let (parsed, trailing) = Parsed::read(headers, &binding.object, binding.epoch, &recipient)
        .ok_or(KeyFailure::Tampered)?;
    if !trailing.is_empty() {
        return Err(KeyFailure::Tampered);
    }
    let commitment = &expected.commitment;
    if parsed.header != commitment.header
        || wire::sha384(&[parsed.authenticated_header]) != commitment.recipient_header
    {
        return Err(KeyFailure::Denied);
    }
    let offset = usize::try_from(binding.offset).map_err(|_| KeyFailure::Invalid)?;
    let index = offset / CHUNK;
    let len = parsed.plan.chunk_len(index).ok_or(KeyFailure::Invalid)?;
    if offset % CHUNK != 0 || len != binding.length as usize {
        return Err(KeyFailure::Invalid);
    }
    if chunk.len() != len + TAG_LEN {
        return Err(KeyFailure::Tampered);
    }
    let leaf = wire::sha384(&[&[0], &parsed.header, &(index as u64).to_be_bytes(), chunk]);
    let mut siblings = proof.iter();
    if root(leaf, index, parsed.plan.count, &mut siblings) != Some(commitment.payload_root)
        || siblings.next().is_some()
    {
        return Err(KeyFailure::Tampered);
    }
    let attempt = attempts.reserve(parsed.header, MAX_OPEN_FAILURES)?;
    let dek = super::unwrap_dek(&parsed, key, &recipient, binding.epoch)?;
    let (body, tag) = chunk.split_at(len);
    let value = parsed.plan.decrypt_chunk(
        &dek,
        &parsed.header,
        index,
        body,
        tag.try_into().expect("tag width"),
    )?;
    attempt.authenticated()?;
    Ok(Opened {
        value,
        policy: requested_uses.clone(),
    })
}

fn root(
    leaf: Digest,
    index: usize,
    count: usize,
    siblings: &mut std::slice::Iter<'_, Digest>,
) -> Option<Digest> {
    if count == 1 {
        return Some(leaf);
    }
    let split = count.next_power_of_two() / 2;
    if index < split {
        let left = root(leaf, index, split, siblings)?;
        Some(wire::sha384(&[&[1], &left, siblings.next()?]))
    } else {
        let right = root(leaf, index - split, count - split, siblings)?;
        Some(wire::sha384(&[&[1], siblings.next()?, &right]))
    }
}
