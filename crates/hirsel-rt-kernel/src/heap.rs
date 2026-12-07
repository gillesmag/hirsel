//! Task-heap range reservations and committed granules.
use std::num::NonZeroUsize;
use std::ptr::{self, NonNull};
#[cfg(miri)]
use std::sync::Mutex;

#[derive(Clone, Copy, Debug)]
pub struct HostMemory;

pub const SLAB: usize = 64 * 1024;
/// Smallest range reservation: 64 granules = 4 MiB (one bitmap word).
pub const MIN_RANGE_GRANULES: usize = u64::BITS as usize;
/// Maximum speculative commit step: 64 granules = 4 MiB.
const MAX_COMMIT_STEP: usize = 64;
const WRITABLE: libc::c_int = libc::PROT_READ | libc::PROT_WRITE;

/// A new aligned virtual reservation. Its creator can transfer ownership to
/// the allocating unit before that unit installs the range's slot bitmap.
pub struct Mapping {
    base: NonNull<u8>,
    /// Total capacity in `SLAB` granules (always a multiple of 64).
    granules: usize,
}

// SAFETY: the reservation owns its mapping and has no thread-local state.
unsafe impl Send for Mapping {}

pub(crate) struct Range {
    mapping: Mapping,
    /// Committed prefix in `SLAB` granules: `[0, committed)` is `PROT_READ | PROT_WRITE`,
    /// `[committed, granules)` is `PROT_NONE`.
    committed: usize,
    /// Number of currently claimed granules (`0` unmaps the range).
    live: usize,
    /// Highest claimed granule index + 1 (always `<= committed`).
    high_water: usize,
    /// Free bitmap: bit `i == 1` means granule `i` is free.
    free: Vec<u64>,
    /// Lowest word index in `free` that may hold a set bit.
    first_free_word: usize,
}

#[cfg(miri)]
struct MiriAllocation(NonNull<u8>, std::alloc::Layout);
#[cfg(miri)]
// SAFETY: protected by `MIRI_RANGES` mutex; owns the backing allocation until Mapping::drop.
unsafe impl Send for MiriAllocation {}
#[cfg(miri)]
static MIRI_RANGES: Mutex<Vec<(usize, MiriAllocation)>> = Mutex::new(Vec::new());

impl Drop for Mapping {
    fn drop(&mut self) {
        #[cfg(miri)]
        {
            let mut ranges = MIRI_RANGES.lock().unwrap();
            if let Some(pos) = ranges
                .iter()
                .position(|(addr, _)| *addr == self.base.addr().get())
            {
                let (_, MiriAllocation(raw, layout)) = ranges.swap_remove(pos);
                // SAFETY: `raw` and `layout` came from `alloc_zeroed` in `Mapping::reserve`.
                unsafe { std::alloc::dealloc(raw.as_ptr(), layout) };
            }
        }
        #[cfg(not(miri))]
        // SAFETY: the range has zero live granules and has been unlinked from its shard.
        unsafe {
            libc::munmap(self.base.as_ptr().cast(), self.granules * SLAB)
        };
    }
}

pub const MIN_PAGE_BYTES: usize = 4096;

/// The native page granularity used to align reservations and discard pages.
#[derive(Clone, Copy)]
pub struct PageSize(usize);

impl PageSize {
    #[inline]
    pub fn native() -> Option<Self> {
        #[cfg(miri)]
        {
            Some(Self(MIN_PAGE_BYTES))
        }
        #[cfg(not(miri))]
        {
            static PAGE: std::sync::OnceLock<Option<PageSize>> = std::sync::OnceLock::new();
            *PAGE.get_or_init(|| {
                // SAFETY: sysconf reads the kernel's immutable page size.
                let bytes = usize::try_from(unsafe { libc::sysconf(libc::_SC_PAGESIZE) }).ok()?;
                (bytes.is_power_of_two() && (MIN_PAGE_BYTES..=SLAB).contains(&bytes))
                    .then_some(Self(bytes))
            })
        }
    }

    #[inline]
    pub fn bytes(self) -> usize {
        self.0
    }
}

impl Mapping {
    /// Reserve an anonymous `PROT_NONE` mapping of `granules` slabs whose `base` is
    /// `SLAB`-aligned and whose `base + prefix` is `align`-aligned.
    #[expect(clippy::unwrap_used, reason = "rounding up stays nonzero")]
    pub fn reserve(
        granules: usize,
        align: usize,
        prefix: usize,
        page_size: PageSize,
        on_request: impl FnOnce(),
    ) -> Option<Self> {
        // Slot indices and extent lengths are stored in u32. The free bitmap
        // has one word for each 64 granules.
        if granules == 0
            || !granules.is_multiple_of(64)
            || u32::try_from(granules).is_err()
            || !align.is_power_of_two()
            || !matches!(prefix, 0 | SLAB)
        {
            return None;
        }
        let len = granules.checked_mul(SLAB)?;
        #[cfg(miri)]
        {
            let _ = page_size;
            let align = align.max(SLAB);
            let total = len.checked_add(align)?;
            let layout = std::alloc::Layout::from_size_align(total, align).ok()?;
            on_request();
            // SAFETY: layout has non-zero size and power-of-two alignment.
            let raw = NonNull::new(unsafe { std::alloc::alloc_zeroed(layout) })?;
            let offset = (align - (prefix % align)) % align;
            // SAFETY: `offset < align`, so `[base, base + len)` lies within `[raw, raw + total)`.
            let base = unsafe { raw.add(offset) };
            MIRI_RANGES
                .lock()
                .unwrap()
                .push((base.addr().get(), MiriAllocation(raw, layout)));
            return Some(Self { base, granules });
        }
        #[cfg(not(miri))]
        {
            let align = align.max(SLAB);
            let extra = if align > page_size.bytes() { align } else { 0 };
            let total = len.checked_add(extra)?;
            if total > isize::MAX as usize {
                return None;
            }
            on_request();
            // SAFETY: reserve an anonymous private PROT_NONE mapping without replacing any address.
            let raw = unsafe {
                libc::mmap(
                    ptr::null_mut(),
                    total,
                    libc::PROT_NONE,
                    libc::MAP_PRIVATE | libc::MAP_ANONYMOUS,
                    -1,
                    0,
                )
            };
            if raw == libc::MAP_FAILED {
                return None;
            }
            // SAFETY: a successful NULL-hint mapping is non-null. Trim excess head
            // and tail pages so `base` is SLAB-aligned and `base + prefix` is align-aligned.
            unsafe {
                let raw = NonNull::new_unchecked(raw.cast::<u8>());
                let payload = raw.add(prefix).map_addr(|address| {
                    NonZeroUsize::new(address.get().next_multiple_of(align)).unwrap()
                });
                let base = payload.sub(prefix);
                let left = base.addr().get() - raw.addr().get();
                let right = total - left - len;
                if left != 0 {
                    libc::munmap(raw.as_ptr().cast(), left);
                }
                if right != 0 {
                    libc::munmap(base.add(len).as_ptr().cast(), right);
                }
                Some(Self { base, granules })
            }
        }
    }
}

impl Range {
    pub fn live_granules(&self) -> usize {
        self.live
    }

    pub fn granules(&self) -> usize {
        self.mapping.granules
    }

    pub fn from_mapping(mapping: Mapping) -> Self {
        let granules = mapping.granules;
        Self {
            mapping,
            committed: 0,
            live: 0,
            high_water: 0,
            free: vec![u64::MAX; granules / 64],
            first_free_word: 0,
        }
    }

    /// # Safety
    /// The index must be within this range.
    pub unsafe fn start(&self, index: u32) -> NonNull<u8> {
        // SAFETY: `index < self.mapping.granules`, lying inside this mapping.
        unsafe { self.mapping.base.add(index as usize * SLAB) }
    }

    fn ensure_committed(&mut self, end: usize) -> bool {
        if end <= self.committed {
            return true;
        }
        let step = self.committed.clamp(1, MAX_COMMIT_STEP);
        let target = end.max((self.committed + step).min(self.mapping.granules));
        if self.commit_to(target) {
            return true;
        }
        // Under a tight RLIMIT_DATA, retry with the exact granules needed.
        target > end && self.commit_to(end)
    }

    fn commit_to(&mut self, target: usize) -> bool {
        #[cfg(miri)]
        {
            self.committed = target;
            true
        }
        #[cfg(not(miri))]
        {
            let from = self.committed;
            let delta = target - from;
            // SAFETY: `[from, target)` lies within this range's reserved PROT_NONE tail.
            let ok = unsafe {
                libc::mprotect(
                    self.mapping.base.add(from * SLAB).as_ptr().cast(),
                    delta * SLAB,
                    WRITABLE,
                ) == 0
            };
            if ok {
                self.committed = target;
            }
            ok
        }
    }

    fn maybe_shrink(&mut self) {
        let trailing = self.committed - self.high_water;
        if trailing < (self.committed / 4).max(4) {
            return;
        }
        let from = self.high_water;
        // SAFETY: `[from, committed)` has no live granules and was discarded on unclaim.
        let ok = unsafe {
            crate::host::decommit(
                self.mapping.base.add(from * SLAB).addr().get(),
                trailing * SLAB,
            )
        };
        if ok {
            self.committed = from;
        }
    }

    pub fn claim_one(&mut self) -> Option<u32> {
        if self.live == self.mapping.granules {
            return None;
        }
        while self.first_free_word < self.free.len() && self.free[self.first_free_word] == 0 {
            self.first_free_word += 1;
        }
        let word = *self.free.get(self.first_free_word)?;
        let bit = word.trailing_zeros() as usize;
        let index = self.first_free_word * 64 + bit;
        if !self.ensure_committed(index + 1) {
            return None;
        }
        self.free[self.first_free_word] &= !(1u64 << bit);
        self.live += 1;
        self.high_water = self.high_water.max(index + 1);
        Some(index as u32)
    }

    /// # Safety
    /// Count is positive, alignment is a power of two, and prefix is zero or one granule.
    pub unsafe fn claim_run(&mut self, count: usize, align: usize, prefix: usize) -> Option<u32> {
        if self.mapping.granules - self.live < count {
            return None;
        }
        let align_granules = (align.max(SLAB)) / SLAB;
        let prefix_granules = prefix / SLAB;
        let base_granule = self.mapping.base.addr().get() / SLAB;
        let offset = (base_granule + prefix_granules) & (align_granules - 1);
        let phase = (align_granules - offset) & (align_granules - 1);
        let start = self.find_run(count, align_granules, phase)?;
        if !self.ensure_committed(start + count) {
            return None;
        }
        self.clear_bits(start, count);
        self.live += count;
        self.high_water = self.high_water.max(start + count);
        Some(start as u32)
    }

    /// # Safety
    /// The caller owns the old span. The new count must be at least the old count.
    pub unsafe fn try_extend(&mut self, start: u32, old_count: u32, new_count: u32) -> bool {
        let start = start as usize;
        let old_end = start + old_count as usize;
        let new_end = start + new_count as usize;
        if new_end > self.mapping.granules {
            return false;
        }
        let added = new_end - old_end;
        if !self.all_free(old_end, added) {
            return false;
        }
        if !self.ensure_committed(new_end) {
            return false;
        }
        self.clear_bits(old_end, added);
        self.live += added;
        self.high_water = self.high_water.max(new_end);
        true
    }

    /// # Safety
    /// The caller holds the claimed span exclusively. All live uses of its pages have ended.
    pub unsafe fn unclaim(&mut self, start: u32, count: u32) -> bool {
        let start = start as usize;
        let count = count as usize;
        self.set_bits(start, count);
        self.first_free_word = self.first_free_word.min(start / 64);
        self.live -= count;
        if self.live == 0 {
            self.high_water = 0;
            return true;
        }
        if start + count == self.high_water {
            self.recompute_high_water();
            self.maybe_shrink();
        }
        false
    }

    fn find_run(&mut self, count: usize, align: usize, phase: usize) -> Option<usize> {
        while self.first_free_word < self.free.len() && self.free[self.first_free_word] == 0 {
            self.first_free_word += 1;
        }
        let mut pos = align_up_phase(self.first_free_word * 64, align, phase);
        while pos + count <= self.mapping.granules {
            let mut cur = pos;
            let end = pos + count;
            let mut blocked = None;
            while cur < end {
                let word_index = cur / 64;
                let bit = cur % 64;
                let shifted = self.free[word_index] >> bit;
                let run = shifted.trailing_ones() as usize;
                let avail = 64 - bit;
                if cur + run >= end {
                    return Some(pos);
                }
                if run < avail {
                    blocked = Some(cur + run);
                    break;
                }
                cur += avail;
            }
            if let Some(zero_at) = blocked {
                pos = align_up_phase(zero_at + 1, align, phase);
            } else {
                return Some(pos);
            }
        }
        None
    }

    fn all_free(&self, start: usize, count: usize) -> bool {
        let mut cur = start;
        let end = start + count;
        while cur < end {
            let word_index = cur / 64;
            let bit = cur % 64;
            let bits = (end - cur).min(64 - bit);
            let mask = bit_mask(bit, bits);
            if self.free[word_index] & mask != mask {
                return false;
            }
            cur += bits;
        }
        true
    }

    fn clear_bits(&mut self, start: usize, count: usize) {
        let mut cur = start;
        let end = start + count;
        while cur < end {
            let word_index = cur / 64;
            let bit = cur % 64;
            let bits = (end - cur).min(64 - bit);
            self.free[word_index] &= !bit_mask(bit, bits);
            cur += bits;
        }
    }

    fn set_bits(&mut self, start: usize, count: usize) {
        let mut cur = start;
        let end = start + count;
        while cur < end {
            let word_index = cur / 64;
            let bit = cur % 64;
            let bits = (end - cur).min(64 - bit);
            self.free[word_index] |= bit_mask(bit, bits);
            cur += bits;
        }
    }

    fn recompute_high_water(&mut self) {
        let mut word = (self.high_water - 1) / 64;
        loop {
            let claimed = !self.free[word];
            if claimed != 0 {
                let top_bit = 63 - claimed.leading_zeros() as usize;
                self.high_water = word * 64 + top_bit + 1;
                return;
            }
            if word == 0 {
                self.high_water = 0;
                return;
            }
            word -= 1;
        }
    }
}

fn align_up_phase(pos: usize, align: usize, phase: usize) -> usize {
    let rem = pos & (align - 1);
    if rem <= phase {
        pos + (phase - rem)
    } else {
        pos + (align - rem) + phase
    }
}

fn bit_mask(bit: usize, bits: usize) -> u64 {
    if bits == 64 {
        u64::MAX
    } else {
        ((1u64 << bits) - 1) << bit
    }
}
