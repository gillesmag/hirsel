//! Stable native handles. A page stays in its pool after its last live slot
//! ends. Pages share aligned backing allocations so the allocator needs
//! alignment padding only once per batch.
//! Each optional payload is reserved beside the hot array, so reserving
//! a handle leaves the payload's pages untouched until it is written.
use std::{
    alloc::{Layout, alloc, handle_alloc_error},
    marker::PhantomData,
    mem::MaybeUninit,
    ptr::{self, NonNull},
    sync::Mutex,
};

const PAGE: usize = 64 * 1024;
const END: u16 = u16::MAX;
#[repr(align(65536))]
struct Extent([MaybeUninit<u8>; PAGE]);
// Grow a busy pool by at most one MiB of contiguous slots per allocation.
const MAX_BATCH: usize = (1 << 20) / PAGE;

struct Page {
    previous: *mut Page,
    next: *mut Page,
    fresh: u16,
    free: u16,
    live: u16,
}

struct Available {
    head: *mut Page,
    batch: usize,
}
// SAFETY: only the arena mutex grants access to page headers and vacant slots.
// Owners access exclusively claimed hot slots and their corresponding payloads.
unsafe impl Send for Available {}

impl Available {
    unsafe fn refill(&mut self) {
        let pages = loop {
            #[expect(clippy::unwrap_used, reason = "the batch is a small constant")]
            let layout = Layout::array::<Extent>(self.batch).unwrap();
            // SAFETY: this process-lived pool exclusively owns the allocation.
            let pages = unsafe { alloc(layout) };
            if !pages.is_null() {
                break pages;
            }
            if self.batch == 1 {
                handle_alloc_error(layout);
            }
            self.batch /= 2;
        };
        for i in 0..self.batch {
            // SAFETY: each page starts at its required alignment, has room for
            // the header and both slot arrays, and is published under the lock.
            unsafe {
                let page = pages.add(i * PAGE).cast::<Page>();
                page.write(Page {
                    previous: ptr::null_mut(),
                    next: ptr::null_mut(),
                    fresh: 0,
                    free: END,
                    live: 0,
                });
                self.insert(page);
            }
        }
        self.batch = (self.batch * 2).min(MAX_BATCH);
    }

    unsafe fn insert(&mut self, page: *mut Page) {
        // SAFETY: caller holds the lock and this page is outside the list.
        unsafe {
            (*page).previous = ptr::null_mut();
            (*page).next = self.head;
            if !self.head.is_null() {
                (*self.head).previous = page;
            }
            self.head = page;
        }
    }

    unsafe fn remove(&mut self, page: *mut Page) {
        // SAFETY: the lock pins the linked neighbours of this member.
        unsafe {
            let (previous, next) = ((*page).previous, (*page).next);
            if previous.is_null() {
                self.head = next;
            } else {
                (*previous).next = next;
            }
            if !next.is_null() {
                (*next).previous = previous;
            }
        }
    }
}

/// A process-lived pool of T slots, each with room for one optional Copy payload.
pub struct SlotPool<T, D: Copy = ()> {
    available: Mutex<Available>,
    types: PhantomData<fn() -> (T, D)>,
}

impl<T, D: Copy> SlotPool<T, D> {
    const START: usize = size_of::<Page>().next_multiple_of(align_of::<T>());
    const COUNT: u16 = {
        assert!(align_of::<T>() >= align_of::<u16>() && size_of::<T>() >= size_of::<u16>());
        assert!(PAGE.is_multiple_of(align_of::<T>()) && PAGE.is_multiple_of(align_of::<D>()));
        let n = (PAGE - Self::START) / (size_of::<T>() + size_of::<D>());
        assert!(n > 1 && n < END as usize);
        n as u16
    };

    pub const fn new() -> Self {
        Self {
            available: Mutex::new(Available {
                head: ptr::null_mut(),
                batch: 1,
            }),
            types: PhantomData,
        }
    }

    /// The caller may initialize T in place. Return the slot to this pool
    /// after moving or dropping T, including on abandonment before writing it.
    pub fn reserve(&'static self) -> NonNull<MaybeUninit<T>> {
        let mut list = self
            .available
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // SAFETY: the lock grants exclusive access to the free list and to the
        // claimed vacant slot. The allocation's provenance spans both arrays.
        unsafe {
            if list.head.is_null() {
                list.refill();
            }
            let page = list.head;
            let hot = page.cast::<u8>().add(Self::START).cast::<MaybeUninit<T>>();
            let slot = if (*page).free == END {
                let index = (*page).fresh;
                (*page).fresh += 1;
                hot.add(usize::from(index))
            } else {
                let slot = hot.add(usize::from((*page).free));
                (*page).free = slot.cast::<u16>().read();
                slot
            };
            (*page).live += 1;
            if (*page).live == Self::COUNT {
                list.remove(page);
            }
            NonNull::new_unchecked(slot)
        }
    }

    /// # Safety
    /// The caller owns the live slot from this pool. Its payload remains at
    /// the returned address until release. Read it only after initialization.
    pub unsafe fn payload(slot: NonNull<T>) -> *mut D {
        let page = slot.as_ptr().map_addr(|n| n & !(PAGE - 1)).cast::<u8>();
        // SAFETY: the aligned end of this page follows the hot slots. D is
        // Copy and needs no destruction when its slot is released or reused.
        unsafe {
            let hot = page.add(Self::START).cast::<T>();
            let index = slot.as_ptr().offset_from_unsigned(hot);
            page.add(PAGE)
                .cast::<D>()
                .sub(usize::from(Self::COUNT) - index)
        }
    }

    /// # Safety
    /// The caller returns the sole claim after ending every borrow and taking
    /// or dropping any initialized value. A reserved slot may be unwritten.
    #[inline(never)]
    pub unsafe fn release(&'static self, slot: NonNull<MaybeUninit<T>>) {
        let page = slot.as_ptr().map_addr(|n| n & !(PAGE - 1)).cast::<Page>();
        let mut list = self
            .available
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // SAFETY: this occupied slot pins the page. Only this lock changes its
        // membership and live count. No other owner remains at zero.
        unsafe {
            let hot = page.cast::<u8>().add(Self::START).cast::<MaybeUninit<T>>();
            let index = slot.as_ptr().offset_from_unsigned(hot) as u16;
            if (*page).live == Self::COUNT {
                list.insert(page);
            }
            slot.as_ptr().cast::<u16>().write((*page).free);
            (*page).free = index;
            (*page).live -= 1;
        }
    }
}

impl<T, D: Copy> Default for SlotPool<T, D> {
    fn default() -> Self {
        Self::new()
    }
}
