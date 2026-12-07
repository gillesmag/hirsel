//! The object fields a Hirsel `hse1` call hands the host as one operand: the purpose
//! byte, the generation and the epoch as `u64`s, each identifier as a `u64` length and
//! its bytes, and for an open the commitment's three digests (`core/core/hse1.hirsel`).

use super::{
    Commitment, Digest, Draws, MAX_RECIPIENTS, ObjectBinding, PUBLIC_KEY_LEN, Purpose, Recipient,
    RecipientId, SealGrant, Sealer,
};
use crate::{SecretPolicy, key_wrap::KeyFailure};
use ring::rand::{SecureRandom, SystemRandom};
use zeroize::Zeroizing;

pub struct Fields<'a> {
    pub binding: ObjectBinding<'a>,
    pub epoch: u64,
    /// Present for an open.
    pub commitment: Option<Commitment>,
}

impl<'a> Fields<'a> {
    /// The fields in `bytes` under the use ceiling `ceiling`, or `None` when they are not
    /// the operand `marshal` writes.
    pub fn parse(bytes: &'a [u8], ceiling: &'a SecretPolicy, committed: bool) -> Option<Self> {
        let (&purpose, rest) = bytes.split_first()?;
        let purpose = match purpose {
            5 => Purpose::BackupChunkSet,
            6 => Purpose::Checkpoint,
            _ => return None,
        };
        let (generation, rest) = word(rest)?;
        let (epoch, mut rest) = word(rest)?;
        let mut ids = [&[][..]; 4];
        for id in &mut ids {
            let (len, tail) = word(rest)?;
            (*id, rest) = tail.split_at_checked(usize::try_from(len).ok()?)?;
        }
        let commitment = if committed {
            let (digests, tail) = rest.split_first_chunk::<144>()?;
            rest = tail;
            let digest = |at: usize| -> Option<Digest> { digests[at..at + 48].try_into().ok() };
            Some(Commitment {
                header: digest(0)?,
                recipient_header: digest(48)?,
                root: digest(96)?,
            })
        } else {
            None
        };
        let [deployment, tenant, namespace, object] = ids;
        rest.is_empty().then_some(Self {
            binding: ObjectBinding {
                deployment,
                tenant,
                namespace,
                object,
                purpose,
                generation,
                use_ceiling: ceiling,
            },
            epoch,
            commitment,
        })
    }
}

fn word(bytes: &[u8]) -> Option<(u64, &[u8])> {
    let (word, rest) = bytes.split_first_chunk::<8>()?;
    Some((u64::from_be_bytes(*word), rest))
}

/// Parse concatenated 1,568-byte ML-KEM-1024 public keys into id-sorted recipients and ids,
/// refusing empty, oversized, truncated or duplicate recipient sets with `Invalid`.
pub fn parse_recipients(publics: &[u8]) -> Result<(Vec<Recipient>, Vec<RecipientId>), KeyFailure> {
    if publics.is_empty() || !publics.len().is_multiple_of(PUBLIC_KEY_LEN) {
        return Err(KeyFailure::Invalid);
    }
    let count = publics.len() / PUBLIC_KEY_LEN;
    if !(1..=MAX_RECIPIENTS).contains(&count) {
        return Err(KeyFailure::Invalid);
    }
    let mut recipients = Vec::with_capacity(count);
    for chunk in publics.chunks_exact(PUBLIC_KEY_LEN) {
        recipients.push(Recipient::from_public_bytes(chunk)?);
    }
    recipients.sort_unstable_by_key(Recipient::id);
    if recipients
        .windows(2)
        .any(|pair| pair[0].id() == pair[1].id())
    {
        return Err(KeyFailure::Invalid);
    }
    let ids = recipients.iter().map(Recipient::id).collect();
    Ok((recipients, ids))
}

/// Fill `out` from the host's cryptographic random source.
pub fn fill_host_random(out: &mut [u8]) -> Result<(), KeyFailure> {
    SystemRandom::new()
        .fill(out)
        .map_err(|_| KeyFailure::Provider("HSE1 random"))
}

/// Start a `Sealer` from `64 + 32 * recipients.len()` raw draw bytes (nonce, DEK, then one
/// 32-byte encapsulation seed per recipient in id order).
pub fn seal_from_draws(
    grant: &SealGrant<'_>,
    recipients: &[Recipient],
    plaintext_len: u64,
    draws: &[u8],
    headers: &mut Vec<u8>,
) -> Result<Sealer, KeyFailure> {
    let Some((nonce, rest)) = draws.split_first_chunk::<32>() else {
        return Err(KeyFailure::Invalid);
    };
    let Some((dek, encaps_bytes)) = rest.split_first_chunk::<32>() else {
        return Err(KeyFailure::Invalid);
    };
    if encaps_bytes.len() != recipients.len() * 32 {
        return Err(KeyFailure::Invalid);
    }
    let (chunks, _) = encaps_bytes.as_chunks::<32>();
    let mut iter = chunks.iter().copied();
    let mut encaps = || iter.next().unwrap_or([0; 32]);
    let refs: Vec<&Recipient> = recipients.iter().collect();
    Sealer::begin(
        grant,
        &refs,
        plaintext_len,
        Draws {
            nonce: *nonce,
            dek: Zeroizing::new(*dek),
            encaps: &mut encaps,
        },
        headers,
    )
}
