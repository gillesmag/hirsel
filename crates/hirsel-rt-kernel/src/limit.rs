/// MEM-22. Also used for the error portion of C allocation results.
#[repr(C)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Capacity {
    pub requested: u64,
    pub available: u64,
}

/// Frozen local record prefix. Emitters compare/subtract available and add the
/// admitted bytes to outstanding. Neither operation is atomic.
#[repr(C)]
pub struct LimitRecord {
    pub available: u64,
    pub outstanding: u64,
}

impl LimitRecord {
    /// A block leaves its charged bytes outstanding on its payer. A frame
    /// or a nested scope only borrows room from the current record.
    #[inline(always)]
    pub fn debit<const PINS: bool>(
        &mut self,
        bytes: Option<u64>,
        injected: bool,
    ) -> Result<(), Capacity> {
        match bytes {
            Some(n) if !injected && n <= self.available => {
                self.available = self.available.wrapping_sub(n);
                if PINS {
                    self.outstanding = self.outstanding.wrapping_add(n);
                }
                Ok(())
            }
            n => Err(Capacity {
                requested: n.unwrap_or(u64::MAX),
                available: self.available,
            }),
        }
    }

    /// Credit a block whose original payer still leads the live limit.
    #[inline(always)]
    pub fn refund_block(&mut self, bytes: u64) {
        self.available = self.available.wrapping_add(bytes);
        self.outstanding = self.outstanding.wrapping_sub(bytes);
    }
}

const PAGE_LEN: usize = 64;

/// One-based slots with stable addresses. Small tables grow geometrically,
/// then in fixed pages. The owner's slot zero is kept inline.
pub struct SlotPages<T> {
    length: usize,
    pages: Vec<Box<[T; PAGE_LEN]>>,
    one: Option<Box<[T; 1]>>,
    two: Option<Box<[T; 2]>>,
    four: Option<Box<[T; 4]>>,
    eight: Option<Box<[T; 8]>>,
    sixteen: Option<Box<[T; 16]>>,
    thirty_two: Option<Box<[T; 32]>>,
}
impl<T> Default for SlotPages<T> {
    fn default() -> Self {
        Self {
            length: 0,
            pages: Vec::new(),
            one: None,
            two: None,
            four: None,
            eight: None,
            sixteen: None,
            thirty_two: None,
        }
    }
}

impl<T> SlotPages<T> {
    fn get_or_allocate(&mut self, start: usize, init: impl FnMut(usize) -> T) -> &[T] {
        match start {
            1 => self
                .one
                .get_or_insert_with(|| Self::allocate_slots(start, init))
                .as_slice(),
            2 => self
                .two
                .get_or_insert_with(|| Self::allocate_slots(start, init))
                .as_slice(),
            4 => self
                .four
                .get_or_insert_with(|| Self::allocate_slots(start, init))
                .as_slice(),
            8 => self
                .eight
                .get_or_insert_with(|| Self::allocate_slots(start, init))
                .as_slice(),
            16 => self
                .sixteen
                .get_or_insert_with(|| Self::allocate_slots(start, init))
                .as_slice(),
            32 => self
                .thirty_two
                .get_or_insert_with(|| Self::allocate_slots(start, init))
                .as_slice(),
            #[expect(clippy::unreachable, reason = "slot pages come in the sizes listed")]
            _ => unreachable!(),
        }
    }

    /// The geometric chunk holding ids `1 << group ..= (2 << group) - 1`.
    fn chunk(&self, group: usize) -> &[T] {
        match group {
            0 => self.one.as_deref().map_or(&[], |chunk| chunk.as_slice()),
            1 => self.two.as_deref().map_or(&[], |chunk| chunk.as_slice()),
            2 => self.four.as_deref().map_or(&[], |chunk| chunk.as_slice()),
            3 => self.eight.as_deref().map_or(&[], |chunk| chunk.as_slice()),
            4 => self
                .sixteen
                .as_deref()
                .map_or(&[], |chunk| chunk.as_slice()),
            5 => self
                .thirty_two
                .as_deref()
                .map_or(&[], |chunk| chunk.as_slice()),
            _ => &[],
        }
    }
    #[cold]
    #[expect(clippy::unwrap_used, reason = "the page for this id was pushed above")]
    pub fn fresh(&mut self, init: impl FnMut(usize) -> T) -> std::ptr::NonNull<T> {
        let id = self.length + 1;
        let slot = if id >= PAGE_LEN {
            if id.is_multiple_of(PAGE_LEN) {
                self.pages.push(Self::allocate_slots(id, init));
            }
            &self.pages.last().unwrap()[id % PAGE_LEN]
        } else {
            let start = 1 << id.ilog2();
            &self.get_or_allocate(start, init)[id - start]
        };
        let slot = std::ptr::NonNull::from(slot);
        self.length += 1;
        slot
    }

    #[expect(clippy::unreachable, reason = "the range yields exactly N slots")]
    fn allocate_slots<const N: usize>(
        start: usize,
        mut init: impl FnMut(usize) -> T,
    ) -> Box<[T; N]> {
        (start..start + N)
            .map(&mut init)
            .collect::<Box<[_]>>()
            .try_into()
            .unwrap_or_else(|_| unreachable!())
    }
    pub fn get(&self, id: usize) -> Option<&T> {
        if id == 0 || id > self.length {
            return None;
        }
        if id >= PAGE_LEN {
            return Some(&self.pages[id / PAGE_LEN - 1][id % PAGE_LEN]);
        }
        let group = id.ilog2() as usize;
        self.chunk(group).get(id - (1 << group))
    }

    pub fn len(&self) -> usize {
        self.length
    }
    pub fn is_empty(&self) -> bool {
        self.length == 0
    }

    pub fn iter(&self) -> impl Iterator<Item = &T> {
        (0..6)
            .flat_map(|group| self.chunk(group))
            .chain(self.pages.iter().flat_map(|page| page.iter()))
            .take(self.length)
    }
}

use crate::region;
pub struct Scheduler;
pub static OPERATIONS: &dyn crate::funding::Operations = &Scheduler;
impl Scheduler {
    pub fn root(capacity: u64) -> crate::funding::Funding {
        // SAFETY: the runtime owns dispatch and lends the table only to the active unit.
        unsafe { crate::funding::Funding::root(capacity, &OPERATIONS) }
    }
}

impl crate::funding::Operations for Scheduler {
    #[cfg(feature = "prof")]
    fn exit_scope(&self, slot: usize, available: u64) {
        crate::mem_prof::slot(slot, available);
        crate::mem_prof::scope_exit(0);
    }
    #[cfg(any(
        feature = "unit-check",
        feature = "charge-observation",
        feature = "prof"
    ))]
    fn object_allocated(&self, pointer: *const u8, bytes: usize, _cell: bool) {
        #[cfg(any(feature = "unit-check", feature = "charge-observation"))]
        crate::peak::allocated(pointer, bytes);
        #[cfg(feature = "prof")]
        crate::mem_prof::alloc(
            pointer,
            bytes,
            if _cell {
                crate::mem_prof::Backing::CauseCell
            } else {
                crate::mem_prof::Backing::Block
            },
        );
    }
    #[cfg(any(
        feature = "unit-check",
        feature = "charge-observation",
        feature = "prof"
    ))]
    fn object_freed(&self, pointer: *const u8, bytes: usize, _profiled: bool) {
        #[cfg(any(feature = "unit-check", feature = "charge-observation"))]
        crate::peak::deallocated(pointer);
        #[cfg(feature = "prof")]
        if _profiled {
            crate::mem_prof::free(pointer, bytes);
        }
    }
    #[cfg(any(
        feature = "unit-check",
        feature = "charge-observation",
        feature = "prof"
    ))]
    fn region_refill(&self, region: &region::Region, pointer: *const u8, bytes: usize) {
        #[cfg(any(feature = "unit-check", feature = "charge-observation"))]
        crate::peak::region_refill(region, bytes);
        #[cfg(feature = "prof")]
        crate::mem_prof::region_refill(region, pointer, bytes);
    }
    #[cfg(feature = "prof")]
    fn region_suspend(&self, region: &region::Region) {
        crate::mem_prof::region_suspend(region);
    }
    #[cfg(feature = "prof")]
    fn region_resume(&self, address: usize) {
        crate::mem_prof::region_resume(address);
    }
    #[cfg(feature = "prof")]
    fn region_free(&self, pointer: *const u8, bytes: usize) {
        crate::mem_prof::free(pointer, bytes);
    }
    fn refused(&self, requested: u64, available: u64) -> crate::limit::Capacity {
        crate::tasks::capacity_refused(requested, available)
    }
    fn record_refund(&self, owner: u64, amount: u64) {
        crate::tasks::record_refund(owner, amount);
    }
    fn poll_after_refund(&self) {
        crate::tasks::poll_after_refund();
    }
    #[cfg(feature = "record")]
    fn before_commit(&self) {
        crate::tasks::before_commit();
    }
    #[cfg(feature = "prof")]
    fn slot(&self, slot: usize, available: u64) {
        crate::mem_prof::slot(slot, available);
    }
    #[cfg(feature = "prof")]
    fn forward(&self, original: usize, winner: usize) {
        crate::mem_prof::forward(original, winner);
    }
    #[cfg(any(feature = "unit-check", feature = "charge-observation"))]
    fn sample(&self) {
        crate::peak::sample();
    }
    #[cfg(feature = "testing")]
    fn bound_depth(&self) -> usize {
        // SAFETY: the active task owns the admission sweep.
        unsafe { (*crate::tasks::current_context()).bound_depth }
    }
}

#[cfg(any(feature = "testing", feature = "charge-observation"))]
#[path = "limit_inject.rs"]
mod inject;

#[inline]
pub fn limit_enter(task: &mut crate::Context, bytes: u64) -> Result<(), crate::limit::Capacity> {
    let result = if let Some(slot) = task.current.reusable_slot() {
        // No operation between selecting and consuming the slot can suspend
        // on success. A refused admission does not consume the selected slot.
        unsafe { task.limit_enter_reused(bytes, slot) }
    } else {
        task.limit_enter(bytes)
    };
    #[cfg(feature = "prof")]
    crate::mem_prof::byte_scope(task.limit_record().addr(), bytes, result.as_ref().err());
    result
}
