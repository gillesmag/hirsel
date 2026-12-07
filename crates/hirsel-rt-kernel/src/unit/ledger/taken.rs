//! An arrival slot remains reserved from publication to receipt or cleaning.
//! After intake its Value and FIFO links live in the same slot.
use super::{Arrival, ConnCore, UnitCtx, Value, WAITERS};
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
    newest: Link,
    #[cfg(feature = "unit-check")]
    len: usize,
}

impl TakenQueue {
    pub fn is_empty(&self) -> bool {
        self.newest.is_none()
    }

    #[cfg(feature = "unit-check")]
    pub fn len(&self) -> usize {
        self.len
    }

    fn oldest(&self, core: &ConnCore) -> Link {
        // SAFETY: the tail of this owner's circular FIFO points to its head.
        unsafe { (*core.taken_slot(self.newest?)).newer }
    }

    pub(super) fn front<'a>(&'a self, core: &'a ConnCore) -> Option<&'a Taken> {
        unsafe { core.taken_slot(self.oldest(core)?).as_ref() }
    }

    pub(in super::super) fn push_back(&mut self, core: &ConnCore, mut item: Taken) {
        #[expect(clippy::unwrap_used, reason = "slot + 1 is nonzero")]
        let index = NonZeroU32::new(item.slot + 1).unwrap();
        let oldest = self.oldest(core).unwrap_or(index);
        let tail = self.newest.unwrap_or(index);
        item.older = Some(tail);
        item.newer = Some(oldest);
        // SAFETY: intake owns the vacant reservation and both neighboring links.
        unsafe {
            core.taken_slot(index).write(item);
            (*core.taken_slot(tail)).newer = Some(index);
            (*core.taken_slot(oldest)).older = Some(index);
        }
        self.newest = Some(index);
        #[cfg(feature = "unit-check")]
        {
            self.len += 1;
        }
    }

    pub(super) fn pop_front(&mut self, core: &ConnCore) -> Option<Taken> {
        Some(self.unlink(core, self.oldest(core)?))
    }

    pub(super) fn pop_back(&mut self, core: &ConnCore) -> Option<Taken> {
        Some(self.unlink(core, self.newest?))
    }

    #[expect(clippy::unwrap_used, reason = "a middle node has both neighbours")]
    fn unlink(&mut self, core: &ConnCore, index: NonZeroU32) -> Taken {
        // SAFETY: the owner removes the node before releasing its reservation.
        unsafe {
            let item = core.taken_slot(index).read();
            if item.newer == Some(index) {
                self.newest = None;
            } else {
                (*core.taken_slot(item.older.unwrap())).newer = item.newer;
                (*core.taken_slot(item.newer.unwrap())).older = item.older;
                if self.newest == Some(index) {
                    self.newest = item.older;
                }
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
        let tail = next;
        std::iter::from_fn(move || {
            // SAFETY: each link addresses a reserved item for the full borrow.
            let item = unsafe { &*self.taken_slot(next?) };
            next = item.older.filter(|older| Some(*older) != tail);
            Some(item)
        })
    }
}

impl ConnCore {
    /// The caller owns the inbox and holds this item's reservation.
    pub fn flat_ptr(&self, t: &Taken) -> *const u8 {
        match &self.extra {
            Some(extra) => Self::flat_slot(extra, t.slot),
            None => t.value.scalar_ptr(),
        }
    }

    #[cfg(feature = "unit-check")]
    pub fn front_tag(&self) -> Option<u64> {
        self.side().taken.front(self).map(|t| t.value.tag)
    }

    /// Admit and copy the oldest taken item before making its slot reusable.
    /// If admission fails, the callback leaves the destination and queue alone.
    pub fn receive_cross<E>(
        &self,
        copy: impl FnOnce(
            u64,
            *const u8,
            *const u8,
            Option<&crate::unit::sockets::CrossingSockets>,
        ) -> Result<(), E>,
    ) -> Option<Result<(), E>> {
        let side = self.side();
        let front = side.taken.front(self)?;
        let ptr = self.flat_ptr(front);
        #[cfg(feature = "unit-check")]
        crate::unit::checked_lock::read_arrival(ptr);
        let (bytes, content) = front.value.cross_parts();
        if let Err(e) = copy(bytes, ptr, content, front.value.item_sockets()) {
            return Some(Err(e));
        }
        let slot = front.slot;
        #[expect(clippy::unwrap_used, reason = "the front was peeked above")]
        let taken = side.taken.pop_front(self).unwrap();
        if slot == 0
            && let Some(extra) = &self.extra
        {
            if let Some(room) = taken.value.into_room() {
                // SAFETY: this taker holds slot 0's reservation until the release.
                unsafe { *extra.spare.get() = room };
            }
        }
        side.release();
        let w = self.release_item(slot, bytes);
        if w & WAITERS != 0 {
            UnitCtx::serve(
                self,
                &mut self
                    .slow
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner),
            );
        }
        Some(Ok(()))
    }
}

impl Drop for ConnCore {
    fn drop(&mut self) {
        let mut pending = mem::take(&mut self.side.get_mut().taken);
        while pending.pop_back(self).is_some() {}
        // SAFETY: the last strong owner must return any unclaimed guest admission.
        drop(unsafe { self.take_guest_charge() });
        // Notices pin this record through their take. Helper survivors pin
        // it until release. Nothing can name it after this final drop.
        #[cfg(feature = "record")]
        crate::recording::units::conn_freed(std::ptr::from_ref(self).addr());
    }
}
