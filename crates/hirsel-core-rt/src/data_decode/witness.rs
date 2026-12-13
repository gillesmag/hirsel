//! The private, versioned decode witness. It names the validator component it
//! was closed for, the result slot, the construction plan and the closed
//! validator operations. A mismatch is refused before anything executes.

/// Envelope magic: a decode witness and nothing else.
pub const MAGIC: [u8; 4] = *b"HDW\x01";
/// The one envelope revision this runtime reads. Any other is refused.
pub const VERSION: u32 = 1;
/// The identity of a closed validator operation table.
pub type Digest = [u8; 32];
/// The digest a witness without validator operations binds: no component.
pub const UNBOUND: Digest = [0; 32];

const HEADER: usize = 4 + 4 + 32 + 8 + 8 + 8;

/// The guest result slot the root block fills.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Slot {
    pub size: u64,
    pub align: u64,
}

/// A witness borrowed from the guest for one decode call.
#[derive(Clone, Copy, Debug)]
pub struct Witness<'a> {
    pub digest: Digest,
    /// `None` only for the in-tree compiler witness, whose slot the FORM call
    /// fixes until the compiler emits this envelope.
    pub slot: Option<Slot>,
    /// The compiler's schema and construction plan.
    pub plan: &'a [u8],
    /// The closed validator operations. Empty rules need no executor.
    pub ops: &'a [u8],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    Truncated,
    Magic,
    Version(u32),
    /// The witness was closed for another component (or none).
    Digest,
    /// The slot is empty or its alignment is not a power of two.
    Slot,
}

fn word(bytes: &[u8], at: usize) -> u64 {
    let mut w = [0; 8];
    w.copy_from_slice(&bytes[at..at + 8]);
    u64::from_le_bytes(w)
}

impl<'a> Witness<'a> {
    /// Open an envelope:
    /// `MAGIC | VERSION u32 | digest [32] | slot size u64 | slot align u64 |
    /// plan length u64 | plan | ops`, little-endian.
    pub fn open(bytes: &'a [u8]) -> Result<Self, Refusal> {
        if bytes.len() < 8 {
            return Err(Refusal::Truncated);
        }
        if bytes[..4] != MAGIC {
            return Err(Refusal::Magic);
        }
        let mut v = [0; 4];
        v.copy_from_slice(&bytes[4..8]);
        let version = u32::from_le_bytes(v);
        if version != VERSION {
            return Err(Refusal::Version(version));
        }
        if bytes.len() < HEADER {
            return Err(Refusal::Truncated);
        }
        let mut digest = [0; 32];
        digest.copy_from_slice(&bytes[8..40]);
        let slot = Slot {
            size: word(bytes, 40),
            align: word(bytes, 48),
        };
        if slot.size == 0 || !slot.align.is_power_of_two() {
            return Err(Refusal::Slot);
        }
        let body = &bytes[HEADER..];
        let plan = usize::try_from(word(bytes, 56))
            .ok()
            .filter(|&n| n <= body.len())
            .ok_or(Refusal::Truncated)?;
        Ok(Self {
            digest,
            slot: Some(slot),
            plan: &body[..plan],
            ops: &body[plan..],
        })
    }

    /// Whether this witness may run on the component `linked`. A witness
    /// without operations binds no component and runs none.
    pub fn bind(&self, linked: Digest) -> Result<bool, Refusal> {
        let expected = if self.ops.is_empty() { UNBOUND } else { linked };
        if self.digest != expected {
            return Err(Refusal::Digest);
        }
        Ok(!self.ops.is_empty())
    }
}
