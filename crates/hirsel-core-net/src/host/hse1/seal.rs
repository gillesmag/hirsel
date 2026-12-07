//! Sealing an HSE1 object one chunk at a time in the caller's buffer
//! (`docs/spec/core-crypto.md` "Sealing").

use super::{
    DEK_LEN, Digest, MAX_RECIPIENTS, Recipient, SealGrant, hpke,
    wire::{self, ChunkPlan},
};
use crate::{
    key_wrap::KeyFailure,
    packet_cipher::{PacketCipher, TAG_LEN},
    secret_kdf::Wiped,
};
use zeroize::Zeroizing;

/// The randomness of one object: the header nonce, the data key, and then 32 bytes of
/// ML-KEM encapsulation randomness for each recipient in id order. A host source makes
/// a fresh object; a recorded tape makes the same object again.
pub struct Draws<'a> {
    pub nonce: [u8; 32],
    pub dek: Zeroizing<[u8; DEK_LEN]>,
    pub encaps: &'a mut dyn FnMut() -> [u8; 32],
}

/// An object being sealed. It holds the payload key until its last chunk is sealed and
/// numbers the chunks itself, so no caller can reuse a nonce or misplace the final flag.
/// A sealer dropped before its last chunk has made no object: H states the length.
pub struct Sealer {
    cipher: Option<Wiped<PacketCipher>>,
    header: Digest,
    plan: ChunkPlan,
    next: usize,
}

impl Sealer {
    /// Append H ‖ R ‖ MAC for an object of `plaintext_len` bytes to `headers`. The data
    /// key, the MAC key and the HPKE secrets are wiped before this returns. A refusal
    /// appends nothing.
    pub fn begin(
        grant: &SealGrant<'_>,
        recipients: &[&Recipient],
        plaintext_len: u64,
        draws: Draws<'_>,
        headers: &mut Vec<u8>,
    ) -> Result<Self, KeyFailure> {
        let mut out = wire::header_prefix(&grant.binding)?;
        let plan = usize::try_from(plaintext_len)
            .ok()
            .and_then(ChunkPlan::new)
            .ok_or(KeyFailure::Invalid)?;
        if !(1..=MAX_RECIPIENTS).contains(&recipients.len()) {
            return Err(KeyFailure::Invalid);
        }
        let mut recipients = recipients.to_vec();
        recipients.sort_unstable_by_key(|recipient| recipient.id());
        if recipients
            .windows(2)
            .any(|pair| pair[0].id() == pair[1].id())
        {
            return Err(KeyFailure::Invalid);
        }
        if !recipients
            .iter()
            .map(|recipient| recipient.id())
            .eq(grant.recipients.iter().copied())
        {
            return Err(KeyFailure::Denied);
        }
        wire::finish_header(&mut out, &draws.nonce, plan);
        let header = wire::header_digest(&out);
        let recipient_start = out.len();
        out.try_reserve_exact(wire::recipient_bytes(recipients.len()))
            .map_err(|_| KeyFailure::Provider("HSE1 header memory"))?;
        out.extend_from_slice(&grant.epoch.to_be_bytes());
        out.extend_from_slice(&(recipients.len() as u16).to_be_bytes());
        for recipient in recipients {
            let id = recipient.id();
            let (info, aad) = wire::wrap_binding(&header, &id, grant.epoch);
            // `m` and the public key give the shared secret, so `m` is wiped as the data key is.
            let encaps = Zeroizing::new((draws.encaps)());
            let (enc, wrapped) = hpke::wrap(recipient, &draws.dek, &info, &aad, &encaps)?;
            out.extend_from_slice(&id);
            wire::write_vec(&mut out, &enc);
            wire::write_vec(&mut out, &wrapped);
        }
        let tag = wire::header_tag(&draws.dek, &header, &out[recipient_start..]);
        out.extend_from_slice(&tag);
        headers
            .try_reserve_exact(out.len())
            .map_err(|_| KeyFailure::Provider("HSE1 header memory"))?;
        headers.extend_from_slice(&out);
        Ok(Self {
            cipher: Some(ChunkPlan::key(&draws.dek, &header)),
            header,
            plan,
            next: 0,
        })
    }

    /// Seal the next chunk in place and write its tag. Every chunk but the last holds
    /// 65,536 bytes and the last the rest. A refusal changes neither the sealer nor
    /// `chunk`. The payload key is wiped when the last chunk is sealed.
    pub fn chunk(&mut self, chunk: &mut [u8], tag: &mut [u8; TAG_LEN]) -> Result<(), KeyFailure> {
        let Some(cipher) = &self.cipher else {
            return Err(KeyFailure::Invalid);
        };
        let len = self.plan.chunk_len(self.next).ok_or(KeyFailure::Invalid)?;
        if chunk.len() != len {
            return Err(KeyFailure::Invalid);
        }
        let (nonce, aad) = self.plan.chunk(&self.header, self.next, len);
        *tag = cipher
            .get()
            .seal(nonce, &aad, chunk)
            .map_err(|_| KeyFailure::Provider("HSE1 payload seal"))?;
        self.next += 1;
        if self.next == self.plan.count {
            self.cipher = None;
        }
        Ok(())
    }
}
