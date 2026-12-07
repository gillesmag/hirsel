//! Opening an HSE1 object: one unwrap of the data key, then any chunk, in any order, by
//! its inclusion proof under the writer's root (`docs/spec/core-crypto.md` "Opening").

use super::{
    DEK_LEN, Digest, OpenGrant, Opener,
    wire::{self, CHUNK, ChunkPlan, Parsed},
};
use crate::{
    host_envelope::PrivateBytes, key_wrap::KeyFailure, packet_cipher::PacketCipher,
    packet_cipher::TAG_LEN, secret_kdf::Wiped,
};
use zeroize::{Zeroize, Zeroizing};

/// An object opened for one recipient. It holds the payload key and one private work
/// chunk, both wiped at drop, and no recipient key.
///
/// Only `Tampered` is a failed open, and the first one ends the opening: every later
/// call answers `Tampered` without using the key. Every other refusal is decided from
/// public bytes and the writer's commitment. The caller that bounds failed opens under
/// one data key charges before `begin` and may release the charge after any outcome that
/// held no `Tampered`.
pub struct Opening {
    cipher: Wiped<PacketCipher>,
    header: Digest,
    root: Digest,
    plan: ChunkPlan,
    work: PrivateBytes,
    tampered: bool,
}

impl Opening {
    /// `headers` is the object's H ‖ R ‖ MAC with nothing after. It must hash to the
    /// writer's header and recipient digests and name `key` among its recipients before
    /// the key is used. The unwrap and the MAC are then the only `Tampered` results.
    pub fn begin(grant: &OpenGrant<'_>, key: &Opener, headers: &[u8]) -> Result<Self, KeyFailure> {
        if !grant.requested_uses.within(grant.binding.use_ceiling) {
            return Err(KeyFailure::Denied);
        }
        let prefix = wire::header_prefix(&grant.binding)?;
        let recipient = key.recipient().id();
        let Some((parsed, [])) = Parsed::read(headers, &prefix, grant.epoch, &recipient) else {
            return Err(KeyFailure::Denied);
        };
        if parsed.header != grant.writer.header
            || wire::sha384(&[parsed.authenticated_header]) != grant.writer.recipient_header
        {
            return Err(KeyFailure::Denied);
        }
        let mut work = PrivateBytes::default();
        work.try_reserve_exact(CHUNK)
            .map_err(|_| KeyFailure::Provider("HSE1 open memory"))?;
        let (info, aad) = wire::wrap_binding(&parsed.header, &recipient, grant.epoch);
        let mut dek = Zeroizing::new([0; DEK_LEN]);
        key.unwrap_into(parsed.enc, parsed.wrapped, &info, &aad, &mut dek)?;
        if !wire::valid_header_tag(&dek, &parsed.header, parsed.recipients, parsed.tag) {
            return Err(KeyFailure::Tampered);
        }
        Ok(Self {
            cipher: ChunkPlan::key(&dek, &parsed.header),
            header: parsed.header,
            root: grant.writer.root,
            plan: parsed.plan,
            work,
            tampered: false,
        })
    }

    /// Open sealed chunk `index` (its ciphertext and then its tag) into the front of `out`
    /// and answer the plaintext length. `proof` is the sibling digests from the leaf's
    /// level up, and must take the chunk's leaf to the writer's root with exactly the
    /// digests of its path. The chunk is decrypted in the private work chunk, so a
    /// refusal leaves `out` as it was.
    pub fn chunk(
        &mut self,
        index: u64,
        proof: &[Digest],
        chunk: &[u8],
        out: &mut [u8],
    ) -> Result<usize, KeyFailure> {
        let len = self.open_work(index, proof, chunk, out.len())?;
        out[..len].copy_from_slice(&self.work);
        Ok(len)
    }

    /// `chunk` for a caller whose sealed chunk and plaintext share one buffer: the
    /// plaintext replaces the front of `chunk` only after the tag verifies, so a refusal
    /// leaves `chunk` as it was.
    pub fn chunk_in_place(
        &mut self,
        index: u64,
        proof: &[Digest],
        chunk: &mut [u8],
    ) -> Result<usize, KeyFailure> {
        let len = self.open_work(index, proof, chunk, chunk.len())?;
        chunk[..len].copy_from_slice(&self.work);
        Ok(len)
    }

    /// Verify chunk `index` and open it into the work chunk for a sink of `room` bytes.
    fn open_work(
        &mut self,
        index: u64,
        proof: &[Digest],
        chunk: &[u8],
        room: usize,
    ) -> Result<usize, KeyFailure> {
        if self.tampered {
            return Err(KeyFailure::Tampered);
        }
        let index = usize::try_from(index).map_err(|_| KeyFailure::Invalid)?;
        let len = self.plan.chunk_len(index).ok_or(KeyFailure::Invalid)?;
        if room < len {
            return Err(KeyFailure::Invalid);
        }
        if chunk.len() != len + TAG_LEN {
            return Err(KeyFailure::Denied);
        }
        let mut siblings = proof.iter();
        let leaf = wire::leaf(&self.header, index, chunk);
        if path_root(leaf, index, self.plan.count, &mut siblings) != Some(self.root)
            || siblings.next().is_some()
        {
            return Err(KeyFailure::Denied);
        }
        let (body, tag) = chunk.split_at(len);
        self.work.clear();
        self.work.extend_from_slice(body);
        let (nonce, aad) = self.plan.chunk(&self.header, index, len);
        let tag = tag.try_into().expect("tag width");
        if self
            .cipher
            .get()
            .open(nonce, &aad, &mut self.work, tag)
            .is_err()
        {
            self.tampered = true;
            self.work.zeroize();
            return Err(KeyFailure::Tampered);
        }
        Ok(len)
    }
}

/// The root that `siblings` give `leaf` at `index` of `count` leaves, or `None` when
/// they run out. The left side takes the largest power of two below `count`.
fn path_root(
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
        let left = path_root(leaf, index, split, siblings)?;
        Some(wire::node(&left, siblings.next()?))
    } else {
        let right = path_root(leaf, index - split, count - split, siblings)?;
        Some(wire::node(siblings.next()?, &right))
    }
}
