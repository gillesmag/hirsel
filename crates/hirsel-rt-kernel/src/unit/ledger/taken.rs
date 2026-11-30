//! An arrival slot remains reserved from publication to receipt or cleaning.
//! After intake its Value and FIFO links live in the same slot.
use super::{Arrival, ConnCore, Value};
use std::{mem, num::NonZeroU32};

type Link = Option<NonZeroU32>;

pub struct Taken {
    pub(super) slot: u32,
    pub(super) value: Value,
    older: Link,
    newer: Link,
}

const _: () = assert!(
    size_of::<Taken>() <= size_of::<Arrival>() && align_of::<Taken>() <= align_of::<Arrival>()
);

impl Taken {
    pub(in super::super) fn new(slot: u32, value: Value) -> Self {
        Self {
            slot,
            value,
            older: None,
            newer: None,
        }
    }

    pub fn value(&self) -> &Value {
        &self.value
    }
}

#[derive(Default)]
pub struct TakenQueue {
    oldest: Link,
    newest: Link,
    #[cfg(feature = "unit-check")]
    len: usize,
}

impl TakenQueue {
    pub fn is_empty(&self) -> bool {
        self.oldest.is_none()
    }

    #[cfg(feature = "unit-check")]
    pub fn len(&self) -> usize {
        self.len
    }

    pub(super) fn front<'a>(&'a self, core: &'a ConnCore) -> Option<&'a Taken> {
        // SAFETY: this owner's FIFO links only its initialized reservations.
        unsafe { core.taken_slot(self.oldest?).as_ref() }
    }

    pub(in super::super) fn push_back(&mut self, core: &ConnCore, mut item: Taken) {
        // Slot indices fit the bounded connection word; zero encodes no link.
        let index = NonZeroU32::new(item.slot + 1).unwrap();
        item.older = self.newest;
        // SAFETY: intake moved the Value out of the arrival. Its reservation
        // excludes publishers until receive or cleanup explicitly releases it.
        unsafe {
            core.taken_slot(index).write(item);
            if let Some(tail) = self.newest {
                (*core.taken_slot(tail)).newer = Some(index);
            } else {
                self.oldest = Some(index);
            }
        }
        self.newest = Some(index);
        #[cfg(feature = "unit-check")]
        {
            self.len += 1;
        }
    }

    pub(super) fn pop_front(&mut self, core: &ConnCore) -> Option<Taken> {
        Some(self.unlink(core, self.oldest?))
    }

    pub(super) fn pop_back(&mut self, core: &ConnCore) -> Option<Taken> {
        Some(self.unlink(core, self.newest?))
    }

    fn unlink(&mut self, core: &ConnCore, index: NonZeroU32) -> Taken {
        // SAFETY: the owning Unit has exclusive access to every linked node.
        // Its slot becomes uninitialized before the caller releases the reservation.
        unsafe {
            let item = core.taken_slot(index).read();
            if let Some(older) = item.older {
                (*core.taken_slot(older)).newer = item.newer;
            } else {
                self.oldest = item.newer;
            }
            if let Some(newer) = item.newer {
                (*core.taken_slot(newer)).older = item.older;
            } else {
                self.newest = item.older;
            }
            #[cfg(feature = "unit-check")]
            {
                self.len -= 1;
            }
            item
        }
    }
}

impl ConnCore {
    fn taken_slot(&self, index: NonZeroU32) -> *mut Taken {
        self.slot_ptr(index.get() - 1).cast()
    }

    /// # Safety
    /// Only the owning Unit may iterate, with no simultaneous take or clean.
    pub unsafe fn taken_newest_first(&self) -> impl Iterator<Item = &Taken> {
        let mut next = unsafe { (*self.side.get()).taken.newest };
        std::iter::from_fn(move || {
            // SAFETY: each link addresses a reserved item for the full borrow.
            let item = unsafe { &*self.taken_slot(next?) };
            next = item.older;
            Some(item)
        })
    }
}

impl Drop for ConnCore {
    fn drop(&mut self) {
        let mut pending = mem::take(&mut self.side.get_mut().taken);
        while pending.pop_back(self).is_some() {}
    }
}
