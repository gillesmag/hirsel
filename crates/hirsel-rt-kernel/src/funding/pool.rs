//! Storage shared by helpers admitted from one payer. Each occupied slot
//! owns its Domain and keeps the page and pool alive through its last refund.
use super::{Domain, Funding, Operations};
use std::{
    cell::UnsafeCell,
    mem::MaybeUninit,
    ptr::NonNull,
    sync::{Arc, Mutex},
};

const PAGE: usize = 16 * 1024;
const FIT: usize = (PAGE - 64) / size_of::<Domain>();
const SLOTS: usize = if FIT < 128 { FIT } else { 128 };
const EMPTY: u128 = u128::MAX >> (128 - SLOTS);

#[derive(Default)]
pub struct DomainPool {
    available: Mutex<Available>,
}

#[derive(Default)]
struct Available(Vec<NonNull<Page>>);
// SAFETY: the mutex serializes page membership, allocation and retirement.
// Only vacant slots are claimed and only the retiring Domain releases its slot.
unsafe impl Send for Available {}

struct Free {
    bits: u128,
    index: usize,
}

#[repr(C, align(16384))]
struct Page {
    pool: Arc<DomainPool>,
    free: UnsafeCell<Free>,
    storage: [UnsafeCell<MaybeUninit<Domain>>; SLOTS],
}
const _: () = assert!(size_of::<Page>() == PAGE);

impl DomainPool {
    /// # Safety
    /// The new Unit serializes its Domain and each of its derived handles.
    pub unsafe fn root(
        self: &Arc<Self>,
        capacity: u64,
        operations: &'static &'static dyn Operations,
    ) -> Funding {
        let domain = Domain::new(capacity, operations, Some(Self::release));
        // SAFETY: the occupied page slot pins the new domain through its last refund.
        unsafe { Domain::publish(self.allocate(domain)) }
    }

    fn allocate(self: &Arc<Self>, domain: Domain) -> NonNull<Domain> {
        let mut available = self
            .available
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let page = match available.0.last() {
            Some(&page) => page,
            None => {
                let storage = Box::<Page>::new_uninit();
                let page = Box::into_raw(storage).cast::<Page>();
                // SAFETY: initialize the header in place. Every member of the
                // array holds MaybeUninit and needs no initial payload write.
                unsafe {
                    (&raw mut (*page).pool).write(Arc::clone(self));
                    (&raw mut (*page).free).write(UnsafeCell::new(Free {
                        bits: EMPTY,
                        index: available.0.len(),
                    }));
                }
                #[expect(clippy::unwrap_used, reason = "a boxed page is non-null")]
                let page = NonNull::new(page).unwrap();
                available.0.push(page);
                page
            }
        };
        // SAFETY: the locked page has a vacant bit. The caller owns the
        // Domain exclusively until it publishes its initialized back pointer.
        unsafe {
            let free = &mut *(*page.as_ptr()).free.get();
            let index = free.bits.trailing_zeros() as usize;
            free.bits &= free.bits - 1;
            if free.bits == 0 {
                available.0.pop();
            }
            // Keep the whole allocation's provenance: the retiring slot also
            // uses this pointer to recover the enclosing page header.
            let slot = page
                .as_ptr()
                .byte_add(std::mem::offset_of!(Page, storage))
                .cast::<Domain>()
                .add(index);
            slot.write(domain);
            NonNull::new_unchecked(slot)
        }
    }

    unsafe fn release(domain: NonNull<Domain>) {
        // SAFETY: allocate derived this pointer from the entire aligned page
        // allocation. This slot's occupied bit pins that page and its pool.
        unsafe {
            let page = domain
                .as_ptr()
                .map_addr(|address| address & !(PAGE - 1))
                .cast::<Page>();
            let base = (&raw const (*page).storage).cast::<Domain>();
            let index = domain.as_ptr().offset_from(base) as usize;
            domain.as_ptr().drop_in_place();
            let pool = Arc::clone(&(*page).pool);
            let mut available = pool
                .available
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let free = &mut *(*page).free.get();
            if free.bits == 0 {
                free.index = available.0.len();
                available.0.push(NonNull::new_unchecked(page));
            }
            free.bits |= 1 << index;
            if free.bits == EMPTY {
                let position = free.index;
                available.0.swap_remove(position);
                if let Some(moved) = available.0.get(position) {
                    (*(*moved.as_ptr()).free.get()).index = position;
                }
                drop(available);
                drop(Box::from_raw(page));
            }
        }
    }
}
