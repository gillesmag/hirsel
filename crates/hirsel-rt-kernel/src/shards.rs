//! Shards claim aligned task-heap granules (64 KiB slabs and multi-granule
//! dedicated extents) from geometric, contiguous-prefix-committed OS ranges.
//!
//! Each `Range` reserves a power-of-two virtual span as `PROT_NONE` (0 bytes of
//! `VmData` and RSS) and commits a contiguous prefix `[0, committed)` via
//! `mprotect(..., PROT_READ | PROT_WRITE)`. Because every commit extends the
//! prefix contiguously and Linux merges adjacent anonymous VMAs with matching
//! protections, each live range stays at most two kernel mappings (one `rw-p`
//! prefix and one `---p` tail, collapsing to one `rw-p` VMA once full). Range
//! sizes grow geometrically up to 4 GiB, keeping the total VMA count logarithmic
//! in heap size across both slabs and large blocks.
//!
//! A dropped 64 KiB slab stays claimed and resident in its shard's `retained`
//! stack, and the next slab claim takes it first without a syscall. Its native
//! pages go back to the host when an idle worker calls `super::purge` or when a
//! large extent reclaims contiguous space. Releasing interior granules discards
//! their physical pages (`sys::discard`, never splitting a Linux VMA); freeing
//! the trailing committed prefix shrinks `committed` back to `PROT_NONE`
//! (returning `VmData`), and emptying a range unmaps it whole.
use crate::heap::{HostMemory, MIN_RANGE_GRANULES, Mapping, Range, SLAB};
use std::{
    cell::Cell,
    ptr::NonNull,
    sync::{
        Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};

pub const SHARD_COUNT: usize = 16;
// Leave room beside the first slabs for buffers to grow in place. Untouched
// pages cost no RSS, and map_range can still retry with the minimum size.
const FIRST_RANGE_GRANULES: usize = (32 << 20) / SLAB;
/// Cap on geometric doubling: 65,536 granules = 4 GiB. Single allocations
/// larger than this still reserve their exact power-of-two granule count.
const MAX_RANGE_GRANULES: usize = 65_536;
static SHARDS: [Mutex<Shard>; SHARD_COUNT] = [const {
    Mutex::new(Shard {
        ranges: Vec::new(),
        retained: Vec::new(),
    })
}; SHARD_COUNT];
// Slabs on every shard's retained stack, so an idle worker with none skips the locks.
static RETAINED: AtomicUsize = AtomicUsize::new(0);

pub fn retaining() -> bool {
    RETAINED.load(Ordering::Relaxed) != 0
}

pub fn next_shard() -> usize {
    static NEXT_SHARD: AtomicUsize = AtomicUsize::new(0);
    NEXT_SHARD.fetch_add(1, Ordering::Relaxed) % SHARD_COUNT
}

struct Shard {
    ranges: Vec<NonNull<Range>>,
    /// Dropped 1-granule slabs, still claimed in their range's bitmap and resident.
    retained: Vec<(NonNull<Range>, u32)>,
}

// SAFETY: all access to a shard's ranges holds the shard mutex. Each live
// slab or extent pins its range, including when its block moves to another worker.
unsafe impl Send for Shard {}

pub struct Slab {
    range: NonNull<Range>,
    start: NonNull<u8>,
    index: u32,
    shard: usize,
}

// SAFETY: a slab owns its claimed bit. The shard lock protects the bitmap;
// which worker holds the slab does not change the range's lifetime.
unsafe impl Send for Slab {}

impl Slab {
    pub fn start(&self) -> NonNull<u8> {
        self.start
    }

    pub(crate) fn claim(
        shard: usize,
        map: impl Fn(usize) -> Option<Mapping>,
    ) -> Result<Self, HostMemory> {
        let mut pool = SHARDS[shard]
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some((range, index)) = pool.retained.pop() {
            RETAINED.fetch_sub(1, Ordering::Relaxed);
            // SAFETY: a retained slab's claimed bit pins its range.
            let start = unsafe { range.as_ref().start(index) };
            return Ok(Self {
                range,
                start,
                index,
                shard,
            });
        }
        if let Some((range, index, start)) = pool.claim_slab() {
            return Ok(Self {
                range,
                start,
                index,
                shard,
            });
        }
        let (want, min) = pool.next_range_granules(1)?;
        drop(pool);
        let fresh = map_range(map, want, min)?;
        let mut pool = SHARDS[shard]
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // Another worker may have inserted the range this shard needed while
        // this mapping was in flight. Use it and drop the duplicate reservation.
        if let Some((range, index, start)) = pool.claim_slab() {
            drop(pool);
            drop(fresh);
            return Ok(Self {
                range,
                start,
                index,
                shard,
            });
        }
        let range = pool.insert_range(fresh);
        // SAFETY: `range` was just inserted under this shard lock and is empty.
        let claimed = unsafe {
            let r = &mut *range.as_ptr();
            r.claim_one().map(|index| (index, r.start(index)))
        };
        let (index, start) = claimed.ok_or(HostMemory)?;
        Ok(Self {
            range,
            start,
            index,
            shard,
        })
    }

    /// Called by the memory thread (or `Page::dispose`) for an empty slab.
    /// Retain its claimed bit until discard completes, so workers cannot reuse
    /// its pages while the syscall runs without the shard lock.
    pub fn dispose(self) -> Result<(), HostMemory> {
        let slab = std::mem::ManuallyDrop::new(self);
        release_extent(slab.shard, slab.range, slab.start, slab.index, 1)
    }
}

impl Drop for Slab {
    #[inline(never)]
    fn drop(&mut self) {
        let mut shard = SHARDS[self.shard]
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        shard.retained.push((self.range, self.index));
        RETAINED.fetch_add(1, Ordering::Relaxed);
    }
}

/// An exclusive multi-granule claim held by a dedicated page. Its owner
/// releases it on disposal, outside the custodian's locks.
#[must_use]
pub(crate) struct Span {
    range: NonNull<Range>,
    base: NonNull<u8>,
    start: u32,
    count: Cell<u32>,
    shard: usize,
}

// SAFETY: each extent is unique. Its range's bitmap is protected by its shard.
unsafe impl Send for Span {}

impl Span {
    pub fn base(&self) -> NonNull<u8> {
        self.base
    }
    pub fn granules(&self) -> usize {
        self.count.get() as usize
    }

    pub fn claim(
        shard: usize,
        granules: usize,
        align: usize,
        prefix: usize,
        map: impl Fn(usize) -> Option<Mapping>,
    ) -> Result<Self, HostMemory> {
        let count = u32::try_from(granules).map_err(|_| HostMemory)?;
        if count == 0 || !align.is_power_of_two() || !matches!(prefix, 0 | SLAB) {
            return Err(HostMemory);
        }
        let mut pool = SHARDS[shard]
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut claimed = pool.claim_run(granules, align, prefix);
        if claimed.is_none() && !pool.retained.is_empty() {
            let retained = std::mem::take(&mut pool.retained);
            RETAINED.fetch_sub(retained.len(), Ordering::Relaxed);
            drop(pool);
            for (range, index) in retained {
                // SAFETY: each retained slab's claimed bit pins its range until released.
                let start = unsafe { range.as_ref().start(index) };
                release_extent(shard, range, start, index, 1)?;
            }
            pool = SHARDS[shard]
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            claimed = pool.claim_run(granules, align, prefix);
        }
        let (range, start, base) = if let Some(claimed) = claimed {
            drop(pool);
            claimed
        } else {
            let (want, min) = pool.next_range_granules(granules)?;
            drop(pool);
            let fresh = map_range(map, want, min)?;
            pool = SHARDS[shard]
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            // As with slabs, prefer a range inserted while this mapping was in
            // flight; the duplicate reservation is unmapped instead of inflating
            // the shard's next geometric size.
            if let Some(found) = pool.claim_run(granules, align, prefix) {
                drop(pool);
                drop(fresh);
                found
            } else {
                let range = pool.insert_range(fresh);
                // SAFETY: `range` was just inserted under this shard lock and aligned
                // so granule 0 satisfies `align` at `base + prefix`.
                let found = unsafe {
                    let r = &mut *range.as_ptr();
                    r.claim_run(granules, align, prefix)
                        .map(|start| (range, start, r.start(start)))
                };
                drop(pool);
                found.ok_or(HostMemory)?
            }
        };
        Ok(Self {
            range,
            base,
            start,
            count: Cell::new(count),
            shard,
        })
    }

    pub fn extend(&self, needed: usize) -> bool {
        let current = self.count.get() as usize;
        if needed <= current {
            return true;
        }
        let Ok(needed_u32) = u32::try_from(needed) else {
            return false;
        };
        let _pool = SHARDS[self.shard]
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // SAFETY: this extent pins its range, and the shard lock serializes bitmap updates.
        let range = unsafe { &mut *self.range.as_ptr() };
        if !unsafe { range.try_extend(self.start, self.count.get(), needed_u32) } {
            return false;
        }
        self.count.set(needed_u32);
        true
    }

    pub fn release(self) -> Result<(), HostMemory> {
        release_extent(
            self.shard,
            self.range,
            self.base,
            self.start,
            self.count.get(),
        )
    }
}

fn map_range(
    map: impl Fn(usize) -> Option<Mapping>,
    want: usize,
    min: usize,
) -> Result<Range, HostMemory> {
    if let Some(mapping) = map(want) {
        return Ok(Range::from_mapping(mapping));
    }
    if min < want
        && let Some(mapping) = map(min)
    {
        return Ok(Range::from_mapping(mapping));
    }
    Err(HostMemory)
}

#[inline(never)]
fn release_extent(
    shard_index: usize,
    range_pointer: NonNull<Range>,
    base: NonNull<u8>,
    start: u32,
    count: u32,
) -> Result<(), HostMemory> {
    let mut shard = SHARDS[shard_index]
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    // SAFETY: the claimed granules pin the range under the shard lock.
    let empties_range = unsafe { range_pointer.as_ref().live_granules() } == count as usize;
    if !empties_range {
        drop(shard);
        // SAFETY: the granules are still claimed and exclusively owned by this caller.
        unsafe { crate::host::discard(base.addr().get(), count as usize * SLAB)? };
        shard = SHARDS[shard_index]
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
    }
    let unused = shard.unclaim(range_pointer, start, count);
    drop(shard);
    drop(unused);
    Ok(())
}

/// Return every retained slab's native pages to the host.
pub fn purge() -> Result<(), HostMemory> {
    if RETAINED.load(Ordering::Relaxed) == 0 {
        return Ok(());
    }
    for (shard_index, shard) in SHARDS.iter().enumerate() {
        let retained = {
            let mut shard = shard
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if shard.retained.is_empty() {
                continue;
            }
            let retained = std::mem::take(&mut shard.retained);
            RETAINED.fetch_sub(retained.len(), Ordering::Relaxed);
            retained
        };
        for (range, index) in retained {
            // SAFETY: each retained slab's claimed bit pins its range until released.
            let start = unsafe { range.as_ref().start(index) };
            release_extent(shard_index, range, start, index, 1)?;
        }
    }
    Ok(())
}

impl Shard {
    fn total_granules(&self) -> usize {
        self.ranges
            .iter()
            .map(|range| {
                // SAFETY: the shard lock owns every listed range.
                unsafe { range.as_ref().granules() }
            })
            .sum()
    }

    fn next_range_granules(&self, need: usize) -> Result<(usize, usize), HostMemory> {
        let min = need
            .max(MIN_RANGE_GRANULES)
            .checked_next_multiple_of(MIN_RANGE_GRANULES)
            .ok_or(HostMemory)?;
        let required = need
            .max(MIN_RANGE_GRANULES)
            .checked_next_power_of_two()
            .unwrap_or(min);
        let geometric = self
            .total_granules()
            .max(FIRST_RANGE_GRANULES)
            .checked_next_power_of_two()
            .unwrap_or(MAX_RANGE_GRANULES)
            .min(MAX_RANGE_GRANULES);
        Ok((geometric.max(required), min))
    }

    fn claim_slab(&mut self) -> Option<(NonNull<Range>, u32, NonNull<u8>)> {
        for &range_pointer in &self.ranges {
            // SAFETY: the shard lock owns every listed range.
            let range = unsafe { &mut *range_pointer.as_ptr() };
            if let Some(index) = range.claim_one() {
                return Some((range_pointer, index, unsafe { range.start(index) }));
            }
        }
        None
    }

    fn claim_run(
        &mut self,
        count: usize,
        align: usize,
        prefix: usize,
    ) -> Option<(NonNull<Range>, u32, NonNull<u8>)> {
        for &range_pointer in &self.ranges {
            // SAFETY: the shard lock owns every listed range.
            let range = unsafe { &mut *range_pointer.as_ptr() };
            if let Some(start) = unsafe { range.claim_run(count, align, prefix) } {
                return Some((range_pointer, start, unsafe { range.start(start) }));
            }
        }
        None
    }

    fn insert_range(&mut self, range: Range) -> NonNull<Range> {
        let pointer = NonNull::from(Box::leak(Box::new(range)));
        self.ranges.push(pointer);
        pointer
    }

    fn unclaim(
        &mut self,
        range_pointer: NonNull<Range>,
        start: u32,
        count: u32,
    ) -> Option<Box<Range>> {
        // SAFETY: the claimed granules pin the range under the shard lock.
        let range = unsafe { &mut *range_pointer.as_ptr() };
        if unsafe { range.unclaim(start, count) } {
            if let Some(position) = self.ranges.iter().position(|&entry| entry == range_pointer) {
                self.ranges.swap_remove(position);
            }
            // SAFETY: all handles into this range are gone and it is unlinked.
            return Some(unsafe { Box::from_raw(range_pointer.as_ptr()) });
        }
        None
    }
}
