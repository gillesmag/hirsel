//! Nonmoving bump pools and one logical charge accumulator per payer run.
use crate::Context;
use crate::allocator::allocate_raw;
use crate::allocator::deallocate_raw;
use crate::funding::Payer;
use crate::limit::Capacity;
use std::alloc::Layout;
use std::cell::{OnceCell, RefCell};
use std::collections::HashMap;
use std::ptr::{self, NonNull};
use std::rc::{Rc, Weak};

/// Region backing starts at one granule. Subsequent chunks can use its
/// remainder as the region-wide growth allowance permits.
pub const GRANULE: usize = 4096;

type PoolKey = (usize, usize);
#[allow(clippy::vec_box)] // Keeping the box reuses the pinned ABI allocation.
#[derive(Default)]
struct Recycled {
    free: RefCell<Vec<Box<Region>>>,
    guest: RefCell<std::collections::HashSet<NonNull<Region>>>,
}

impl Drop for Recycled {
    fn drop(&mut self) {
        for region in self.guest.get_mut().drain() {
            // SAFETY: these regions were opened by this task and never returned.
            unsafe { drop(Box::from_raw(region.as_ptr())) };
        }
    }
}

/// Only the owning task opens or closes these non-send regions. A weak
/// backreference lets the Rust API's region outlive its original context.
#[derive(Default)]
pub struct RegionCache(OnceCell<crate::installed::Installed<Rc<Recycled>>>);

impl RegionCache {
    pub(crate) fn initialized(&self) -> bool {
        self.0.get().is_some()
    }
}

#[derive(Clone, Copy)]
struct Cursor {
    next: *mut u8,
    end: *mut u8,
    capacity: usize,
}
impl Cursor {
    const EMPTY: Self = Self {
        next: ptr::null_mut(),
        end: ptr::null_mut(),
        capacity: 0,
    };
}

#[derive(Clone, Copy)]
struct Entry {
    payer: Payer,
    charge: u64,
}
struct Chunk {
    pointer: NonNull<u8>,
    layout: Layout,
}

impl Drop for Chunk {
    fn drop(&mut self) {
        // SAFETY: the cached backing owns this disjoint native allocation.
        unsafe { deallocate_raw(self.pointer) };
        #[cfg(feature = "unit-check")]
        CHUNK_RELEASES.with(|count| count.set(count.get() + 1));
    }
}

/// The active pool and last-entry index are published for emitter inlining. A builder
/// remembers its entry index and its own retained charge, never an object header.
#[repr(C)]
pub struct Region {
    cursor: *mut u8,
    end: *mut u8,
    entry: usize,
    payer: *mut crate::limit::LimitRecord,
    charge: u64,
    size: usize,
    alignment: usize,
    occupied: usize,
    stride: usize,
    capacity: usize,
    reserved: usize,
    used_chunks: usize,
    previous_used_chunks: usize,
    pools: HashMap<PoolKey, Cursor>,
    cache: Weak<Recycled>,
    inline: [Option<Entry>; 4],
    extra: Vec<Entry>,
    chunks: Vec<Chunk>,
    #[cfg(any(
        feature = "unit-check",
        feature = "charge-observation",
        feature = "prof"
    ))]
    observer: &'static dyn crate::funding::Operations,
}
impl Region {
    pub fn open(context: &Context) -> Box<Self> {
        let cache = context
            .regions
            .0
            .get_or_init(|| crate::installed::Installed::new(Rc::default()));
        let mut region = cache
            .free
            .borrow_mut()
            .pop()
            .unwrap_or_else(|| Box::new(Self::new(Rc::downgrade(cache), context)));
        region.pools.clear();
        region
    }

    #[expect(clippy::unwrap_used, reason = "guest custody opens regions first")]
    pub fn open_guest(context: &Context) -> *mut Self {
        let region = Box::into_raw(Self::open(context));
        if context.allocation_custody != 0 {
            context
                .regions
                .0
                .get()
                .unwrap()
                .guest
                .borrow_mut()
                .insert(NonNull::new(region).unwrap());
        }
        region
    }

    pub unsafe fn close_guest(region: *mut Self) {
        let owned = unsafe { Box::from_raw(region) };
        if let Some(cache) = owned.cache.upgrade() {
            cache.guest.borrow_mut().remove(&NonNull::from(&*owned));
        }
        owned.close();
    }

    fn new(cache: Weak<Recycled>, _context: &Context) -> Self {
        Self {
            cursor: ptr::null_mut(),
            end: ptr::null_mut(),
            entry: usize::MAX,
            payer: ptr::null_mut(),
            charge: 0,
            size: 0,
            alignment: 0,
            occupied: 0,
            stride: 0,
            capacity: 0,
            reserved: 0,
            used_chunks: 0,
            previous_used_chunks: 0,
            pools: HashMap::new(),
            cache,
            inline: [None; 4],
            extra: Vec::new(),
            chunks: Vec::new(),
            #[cfg(any(
                feature = "unit-check",
                feature = "charge-observation",
                feature = "prof"
            ))]
            observer: _context.payer().operations(),
        }
    }
    #[inline(always)]
    #[expect(clippy::unwrap_used, reason = "callers index live entries")]
    fn entry_mut(&mut self, index: usize) -> &mut Entry {
        if index < 4 {
            self.inline[index].as_mut().unwrap()
        } else {
            &mut self.extra[index - 4]
        }
    }
    #[inline(always)]
    fn charge(&mut self, payer: Payer, charge: u64) {
        if self.charge != 0 && self.payer == payer.record_pointer() {
            self.charge = self.charge.wrapping_add(charge);
        } else {
            self.change_payer(payer, charge);
        }
    }
    #[cold]
    fn change_payer(&mut self, payer: Payer, charge: u64) {
        if !self.payer.is_null() {
            let last = Entry {
                payer: unsafe { Payer::from_current(self.payer) },
                charge: self.charge,
            };
            if self.entry < 4 {
                self.inline[self.entry] = Some(last);
            } else {
                self.extra.push(last);
            }
        }
        self.entry = self.entry.wrapping_add(1);
        self.payer = payer.record_pointer();
        self.charge = charge;
    }
    #[inline]
    #[expect(clippy::unwrap_used, reason = "admission refuses an unpriced charge")]
    pub fn allocate(
        &mut self,
        context: &Context,
        bytes: usize,
        align: usize,
        charge: Option<u64>,
    ) -> Result<NonNull<u8>, Capacity> {
        let payer = context.payer();
        #[cfg(feature = "prof")]
        let borrow = BorrowedRegion::new(self);
        payer.admit(charge)?;
        #[cfg(feature = "prof")]
        drop(borrow);
        Ok(self.allocate_admitted(payer, bytes, align, charge.unwrap()))
    }

    #[inline]
    pub fn allocate_admitted(
        &mut self,
        payer: Payer,
        bytes: usize,
        align: usize,
        charge: u64,
    ) -> NonNull<u8> {
        if charge != 0 {
            self.charge(payer, charge);
        }
        self.bump(bytes, align)
    }

    #[inline]
    fn bump(&mut self, bytes: usize, align: usize) -> NonNull<u8> {
        if (self.size, self.alignment) == (bytes, align) {
            let stride = self.stride;
            if stride <= self.end.addr() - self.cursor.addr() {
                return self.take(stride);
            }
        }
        self.refill(bytes, align)
    }

    fn take(&mut self, stride: usize) -> NonNull<u8> {
        let pointer = self.cursor;
        self.cursor = pointer.wrapping_add(stride);
        self.occupied += stride;
        // SAFETY: the active chunk owns this aligned, disjoint slot.
        unsafe { NonNull::new_unchecked(pointer) }
    }

    #[cold]
    pub fn refill(&mut self, bytes: usize, align: usize) -> NonNull<u8> {
        let slot = Layout::from_size_align(bytes.max(1), align)
            .unwrap_or_else(|_| crate::run_stop::stop_static(b"HostMemory"))
            .pad_to_align();
        let stride = slot.size();
        let key = (bytes, align);
        let active = (self.size, self.alignment);
        if key != active {
            if self.capacity != 0 {
                self.pools.insert(
                    active,
                    Cursor {
                        next: self.cursor,
                        end: self.end,
                        capacity: self.capacity,
                    },
                );
            }
            let cursor = self.pools.remove(&key).unwrap_or(Cursor::EMPTY);
            self.cursor = cursor.next;
            self.end = cursor.end;
            self.capacity = cursor.capacity;
            (self.size, self.alignment) = key;
            self.stride = stride;
            if stride <= self.end.addr() - self.cursor.addr() {
                return self.take(stride);
            }
        }
        // Adapt bumpalo's geometric refill to a region-wide ceiling. A pool
        // miss may leave a tail in another pool, so doubling alone can overshoot.
        let occupied = self
            .occupied
            .checked_add(stride)
            .unwrap_or_else(|| crate::run_stop::stop_static(b"HostMemory"));
        let room = occupied.saturating_mul(2).saturating_add(GRANULE) - self.reserved;
        let desired = if self.reserved == 0 {
            stride
                .checked_next_multiple_of(GRANULE)
                .unwrap_or_else(|| crate::run_stop::stop_static(b"HostMemory"))
        } else {
            self.capacity.saturating_mul(2).max(stride)
        };
        let layout = Layout::from_size_align(desired.min(room), align)
            .unwrap_or_else(|_| crate::run_stop::stop_static(b"HostMemory"));
        let pointer = self.chunk(layout);
        self.capacity = layout.size();
        self.reserved += layout.size();
        self.cursor = pointer.as_ptr();
        self.end = pointer.as_ptr().wrapping_add(layout.size());
        let result = self.take(stride);
        #[cfg(any(
            feature = "unit-check",
            feature = "charge-observation",
            feature = "prof"
        ))]
        self.observer
            .region_refill(self, pointer.as_ptr(), layout.size());
        result
    }

    fn chunk(&mut self, layout: Layout) -> NonNull<u8> {
        let i = self.used_chunks;
        if let Some(found) = self.chunks[i..]
            .iter()
            .position(|chunk| chunk.layout == layout)
        {
            self.chunks.swap(i, i + found);
        } else {
            let chunk = Chunk {
                pointer: allocate_raw(layout),
                layout,
            };
            #[cfg(feature = "unit-check")]
            CHUNK_REQUESTS.with(|count| count.set(count.get() + 1));
            if i == self.chunks.len() {
                self.chunks.push(chunk);
            } else {
                self.chunks[i] = chunk;
            }
        }
        self.used_chunks += 1;
        self.chunks[i].pointer
    }

    /// Refund only this builder's tail through its original payer entry.
    /// # Safety
    /// The live builder owns `previous` bytes in `entry`, and retains at most
    /// that amount. No other builder lowers this reservation.
    pub unsafe fn lower_charge(&mut self, entry: usize, previous: u64, retained: u64) {
        let refund = previous - retained;
        if refund == 0 {
            return;
        }
        #[cfg(feature = "prof")]
        let _borrow = BorrowedRegion::new(self);
        if entry == self.entry {
            unsafe { Payer::from_current(self.payer) }.refund(refund);
            self.charge = self.charge.wrapping_sub(refund);
        } else {
            let record = self.entry_mut(entry);
            record.payer.refund(refund);
            record.charge = record.charge.wrapping_sub(refund);
        }
    }
    pub fn entry(&self) -> usize {
        self.entry
    }

    pub fn slack(&self) -> usize {
        self.physical_bytes() - self.occupied
    }

    pub fn physical_bytes(&self) -> usize {
        self.reserved
    }

    fn refund(&mut self) {
        if self.charge != 0 {
            unsafe { Payer::from_current(self.payer) }.refund(self.charge);
        }
        for entry in self.inline.iter().flatten().chain(self.extra.iter()) {
            entry.payer.refund(entry.charge);
        }
        self.charge = 0;
        self.inline.fill(None);
        self.extra.clear();
    }

    /// Return the recently used chunks and their metadata to the cache.
    /// Closing refunds payer runs and can release one stale chunk.
    pub fn close(mut self: Box<Self>) {
        #[cfg(feature = "prof")]
        for chunk in &self.chunks[..self.used_chunks] {
            self.observer
                .region_free(chunk.pointer.as_ptr(), chunk.layout.size());
        }
        self.refund();
        if let Some(cache) = self.cache.upgrade() {
            if self.used_chunks != 0 {
                // Adapt bumpalo's reset: keep enough chunks for the
                // larger of the last two uses and retire unused chunks one at a time.
                if self.chunks.len() > self.used_chunks.max(self.previous_used_chunks) {
                    self.chunks.pop();
                }
                self.previous_used_chunks = self.used_chunks;
            }
            self.cursor = ptr::null_mut();
            self.end = ptr::null_mut();
            self.entry = usize::MAX;
            self.payer = ptr::null_mut();
            self.size = 0;
            self.alignment = 0;
            self.occupied = 0;
            self.stride = 0;
            self.capacity = 0;
            self.reserved = 0;
            self.used_chunks = 0;
            cache.free.borrow_mut().push(self);
        }
    }
}

#[cfg(feature = "unit-check")]
pub fn cached_backing(context: &Context) -> (usize, usize) {
    #[expect(clippy::unwrap_used, reason = "unit check: a region was cached first")]
    let cache = context.regions.0.get().unwrap().free.borrow();
    #[expect(clippy::unwrap_used, reason = "unit check: a region was cached first")]
    let chunks = &cache.last().unwrap().chunks;
    (
        chunks.len(),
        chunks.iter().map(|chunk| chunk.layout.size()).sum(),
    )
}

impl Drop for Region {
    fn drop(&mut self) {
        self.refund();
    }
}

#[cfg(feature = "unit-check")]
thread_local! {
    pub static CHUNK_REQUESTS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    pub static CHUNK_RELEASES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(feature = "prof")]
struct BorrowedRegion(&'static dyn crate::funding::Operations, usize);
#[cfg(feature = "prof")]
impl BorrowedRegion {
    fn new(region: &Region) -> Self {
        region.observer.region_suspend(region);
        Self(region.observer, std::ptr::from_ref(region).addr())
    }
}
#[cfg(feature = "prof")]
impl Drop for BorrowedRegion {
    fn drop(&mut self) {
        self.0.region_resume(self.1);
    }
}

#[cfg(feature = "unit-check")]
impl Region {
    pub fn assert_prefix_layout() {
        use hirsel_core_layout::abi_layout::*;
        assert_eq!(std::mem::offset_of!(Region, cursor), REGION_CURSOR);
        assert_eq!(std::mem::offset_of!(Region, end), REGION_END);
        assert_eq!(std::mem::offset_of!(Region, entry), REGION_ENTRY);
        assert_eq!(std::mem::offset_of!(Region, payer), REGION_PAYER);
        assert_eq!(std::mem::offset_of!(Region, charge), REGION_CHARGE);
    }
}
