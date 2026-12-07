//! The object fields a Hirsel `hse1` call hands the host as one operand: the purpose
//! byte, the generation and the epoch as `u64`s, each identifier as a `u64` length and
//! its bytes, and for an open the commitment's three digests (`core/core/hse1.hirsel`).

use super::{Commitment, Digest, ObjectBinding, Purpose};
use crate::SecretPolicy;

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
