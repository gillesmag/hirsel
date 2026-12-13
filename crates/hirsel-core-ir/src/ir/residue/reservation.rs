use crate::{AddressBase, BlockId, Inst, ReadMode, ValueId};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ByteCount {
    Value(ValueId),
    ViewLength(ValueId),
    Constant(u64),
}

#[derive(Default)]
pub struct ReservedBytes {
    terms: Vec<ByteCount>,
    constant: u64,
}

impl ReservedBytes {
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
