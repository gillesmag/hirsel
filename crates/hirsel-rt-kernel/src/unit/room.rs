//! Byte and slot accounting for a unit connection. The occupancy word and the limits use the same byte and slot fields.
use crate::unit::atomics::AtomicU64;
use hirsel_core_layout::charge::{
    CONNECTION_MAX_CAPACITY as MAX_CAP, CONNECTION_MAX_ROOM as MAX_ROOM,
};
use std::sync::atomic::Ordering;

pub const SEALED: u64 = 1 << 63;
pub const WAITERS: u64 = 1 << 62;
const SLOT_SHIFT: u32 = 40;
const SLOT: u64 = 1 << SLOT_SHIFT;
const BYTES: u64 = MAX_ROOM;
pub const BITMAP_CAP: u32 = 22;
const SLOTS: u64 = MAX_CAP << SLOT_SHIFT;

fn first_free_bit(w: u64) -> u64 {
    let free = !w & SLOTS;
    free & free.wrapping_neg()
}

pub struct Room(u64);

impl Room {
    pub fn new(slots: u64, bytes: u64) -> Self {
        assert!(slots > 0 && slots <= MAX_CAP && bytes <= MAX_ROOM);
        Self(slots << SLOT_SHIFT | bytes)
    }

    pub fn bytes(&self) -> u64 {
        self.0 & BYTES
    }
    pub(super) fn slots(&self) -> u64 {
        self.0 >> SLOT_SHIFT
    }

    pub fn first_free_slot(before: u64) -> u32 {
        first_free_bit(before).trailing_zeros() - SLOT_SHIFT
    }

    #[inline]
    pub fn admit_fast(&self, word: &AtomicU64, bytes: u64) -> Result<u64, u64> {
        word.compare_exchange(0, SLOT + bytes, Ordering::AcqRel, Ordering::Acquire)
            .or_else(|w| {
                if w & (SEALED | WAITERS) != 0 {
                    return Err(w);
                }
                word.try_update(Ordering::AcqRel, Ordering::Acquire, |w| {
                    if w & (SEALED | WAITERS) == 0 {
                        self.admit_item(w, bytes)
                    } else {
                        None
                    }
                })
            })
    }

    #[inline]
    pub fn occupied(&self, w: u64) -> u64 {
        let field = (w & SLOTS) >> SLOT_SHIFT;
        if self.slots() <= u64::from(BITMAP_CAP) {
            u64::from(field.count_ones())
        } else {
            field
        }
    }

    #[inline]
    pub fn admit_item(&self, w: u64, bytes: u64) -> Option<u64> {
        let bit = if self.slots() <= u64::from(BITMAP_CAP) {
            let bit = first_free_bit(w);
            if bit == 0 || bit.trailing_zeros() - SLOT_SHIFT >= self.slots() as u32 {
                return None;
            }
            bit
        } else {
            if self.occupied(w) >= self.slots() {
                return None;
            }
            SLOT
        };
        ((w & BYTES) + bytes <= self.bytes()).then(|| w + bit + bytes)
    }

    #[inline]
    pub fn release(&self, word: &AtomicU64, index: u32, bytes: u64) -> u64 {
        let slot = if self.slots() > u64::from(BITMAP_CAP) {
            SLOT
        } else {
            SLOT << index
        };
        word.fetch_sub(slot + bytes, Ordering::AcqRel)
    }

    #[inline]
    pub fn used(word: &AtomicU64) -> u64 {
        word.load(Ordering::Acquire) & BYTES
    }

    #[inline]
    pub fn refund(word: &AtomicU64, n: u64) {
        let w = word.fetch_sub(n, Ordering::AcqRel);
        assert!(w & BYTES >= n, "a negative room balance");
    }
}
