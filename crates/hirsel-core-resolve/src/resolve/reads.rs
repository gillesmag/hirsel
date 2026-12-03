use super::*;

#[inline]
pub(super) fn lookup_key(
    scope: LookupScope,
    symbol: Symbol,
    ns: Namespace,
    construct: bool,
) -> u128 {
    let (tag, id) = match scope {
        LookupScope::Local(id) => (0u128, id),
        LookupScope::Bind(id) => (1, id),
        LookupScope::Label(id) => (2, id),
        LookupScope::Module(id) => (3, id.0),
        LookupScope::Prelude(id) => (4, id.0),
        LookupScope::Modules(id) => (5, id.0),
        LookupScope::Children(id) => (6, id.0),
        LookupScope::Variants(id) => (7, id.0),
    };
    ((id as u128) << 42)
        | (tag << 39)
        | ((construct as u128) << 38)
        | (((ns == Namespace::Value) as u128) << 37)
        | symbol.0 as u128
}

#[derive(Clone, Copy, Default)]
struct ReadBucket {
    low: u64,
    high: u32,
    generation: u32,
}

#[derive(Default)]
pub(super) struct ReadSet {
    buckets: Vec<ReadBucket>,
    pub(super) generation: u32,
}

impl ReadSet {
    pub(super) fn reset(&mut self, bound: usize) {
        let capacity = bound.saturating_mul(2).max(16).next_power_of_two();
        if capacity > self.buckets.len() {
            self.buckets.resize(capacity, ReadBucket::default());
        }
        self.generation = self.generation.wrapping_add(1);
        if self.generation == 0 {
            self.buckets.fill(ReadBucket::default());
            self.generation = 1;
        }
    }
    #[inline]
    pub(super) fn insert(&mut self, key: u128) -> bool {
        let mixed = (key as u64) ^ ((key >> 64) as u64).wrapping_mul(0x517cc1b727220a95);
        let hash = mixed.rotate_left(26).wrapping_mul(0x517cc1b727220a95);
        let mask = self.buckets.len() - 1;
        let mut slot = (hash ^ (hash >> 32)) as usize & mask;
        loop {
            let b = &mut self.buckets[slot];
            if b.generation != self.generation {
                *b = ReadBucket {
                    low: key as u64,
                    high: (key >> 64) as u32,
                    generation: self.generation,
                };
                return true;
            }
            if b.low == key as u64 && b.high == (key >> 64) as u32 {
                return false;
            }
            slot = (slot + 1) & mask;
        }
    }
}

#[derive(Clone, Copy, Default)]
pub(super) struct ReadWord {
    pub(super) bits: u64,
    pub(super) generation: u32,
}
