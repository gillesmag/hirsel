//! Byte capacity established by a successful reserve. A checked unsigned sum
//! bounds each of its nonnegative summands. Repeated summands are distinct
//! ranges. COPY work and logical-length publication are separate operations.
use crate::{AddressBase, BlockId, Inst, ReadMode, ValueId};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ByteCount {
    Value(ValueId),
    /// The length word of an entry parameter under a whole-call view loan.
    ViewLength(ValueId),
    Constant(u64),
}

#[derive(Default)]
pub struct ReservedBytes {
    terms: Vec<ByteCount>,
    constant: u64,
}

impl ReservedBytes {
    /// Add an operand of the checked total on its normal continuation.
    pub fn add(&mut self, count: ByteCount) {
        match count {
            ByteCount::Constant(n) => self.constant = self.constant.saturating_add(n),
            _ => self.terms.push(count),
        }
    }

    pub fn consume(&mut self, count: ByteCount) -> bool {
        match count {
            ByteCount::Constant(n) if n <= self.constant => self.constant -= n,
            ByteCount::Constant(_) => return false,
            _ => {
                let Some(i) = self.terms.iter().rposition(|term| *term == count) else {
                    return false;
                };
                self.terms.swap_remove(i);
            }
        }
        true
    }
}

/// A successful append carries the remaining range onto its normal exit.
/// Crossing any other block boundary loses it, including merges and waits.
pub struct Reservation {
    pub owner: AddressBase,
    pub bytes: ReservedBytes,
    pub block: BlockId,
    pub next: usize,
}

impl Reservation {
    pub fn continues(
        &self,
        owner: AddressBase,
        block: BlockId,
        open: &[Inst],
        frozen_read: impl Fn(ValueId) -> bool,
    ) -> bool {
        self.owner == owner && self.block == block && open.get(self.next..).is_some_and(|rows| {
            rows.iter().all(|row| matches!(row,
                Inst::Address { .. } | Inst::Pointer { .. } | Inst::Const { .. } |
                Inst::BuiltinUse { .. } | Inst::Step { .. } | Inst::Binary { .. } | Inst::ReadStatic { .. }
            ) || matches!(row, Inst::Read {result, mode: ReadMode::Bits, ..} if frozen_read(*result)))
        })
    }
}
