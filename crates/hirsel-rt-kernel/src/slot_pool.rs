//! Stable native handles. A page returns to the allocator with its last live
//! slot. Each optional payload is reserved beside the hot array, so reserving
//! a handle leaves the payload's pages untouched until it is written.
use std::{
    alloc::{Layout, alloc, dealloc, handle_alloc_error},
    marker::PhantomData,
    mem::MaybeUninit,
    ptr::{self, NonNull},
    sync::Mutex,
};

const PAGE: usize = 64 * 1024;
const END: u16 = u16::MAX;
#[repr(align(65536))]
struct Extent([MaybeUninit<u8>; PAGE]);
const LAYOUT: Layout = Layout::new::<Extent>();

struct Page {
    previous: *mut Page,
    next: *mut Page,
    fresh: u16,
    free: u16,
    live: u16,
}

struct Available(*mut Page);
// SAFETY: only the arena mutex grants access to page headers and vacant slots.
// Owners access exclusively claimed hot slots and their corresponding payloads.
unsafe impl Send for Available {}

impl Available {
    unsafe fn insert(&mut self, page: *mut Page) {
        // SAFETY: caller holds the lock and this page is outside the list.
        unsafe {
            (*page).previous = ptr::null_mut();
            (*page).next = self.0;
            if !self.0.is_null() {
                (*self.0).previous = page;
            }
            self.0 = page;
        }
    }

    unsafe fn remove(&mut self, page: *mut Page) {
        // SAFETY: the lock pins the linked neighbours of this member.
        unsafe {
            let (previous, next) = ((*page).previous, (*page).next);
            if previous.is_null() {
                self.0 = next;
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
            available: Mutex::new(Available(ptr::null_mut())),
            types: PhantomData,
        }
    }

    /// The caller may initialize T in place. Return the slot to this pool
    /// after moving or dropping T, including on abandonment before writing it.
    pub fn reserve(&'static self) -> NonNull<MaybeUninit<T>> {
        let mut list = self.available.lock().unwrap();
        // SAFETY: the lock grants exclusive access to the free list and to the
        // claimed vacant slot. The allocation's provenance spans both arrays.
        unsafe {
            if list.0.is_null() {
                let page = alloc(LAYOUT).cast::<Page>();
                if page.is_null() {
                    handle_alloc_error(LAYOUT);
                }
                page.write(Page {
                    previous: ptr::null_mut(),
                    next: ptr::null_mut(),
                    fresh: 0,
                    free: END,
                    live: 0,
                });
                list.0 = page;
            }
            let page = list.0;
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
    pub unsafe fn release(&'static self, slot: NonNull<MaybeUninit<T>>) {
        let page = slot.as_ptr().map_addr(|n| n & !(PAGE - 1)).cast::<Page>();
        let mut list = self.available.lock().unwrap();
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
            if (*page).live == 0 {
                list.remove(page);
                drop(list);
                dealloc(page.cast(), LAYOUT);
            }
        }
    }
}

impl<T, D: Copy> Default for SlotPool<T, D> {
    fn default() -> Self {
        Self::new()
    }
}
