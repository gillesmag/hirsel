//! The empty dedicated-page cache: emptied mappings kept resident for reuse,
//! indexed so a request finds its page without scanning the whole cache.

use super::{Class, DEDICATED_REUSE_MARGIN, DEDICATED_REUSE_WASTE, Page, PagePointer, page_bytes};
use crate::abi_layout::own_prefix;
use std::cmp::Reverse;
use std::collections::BTreeMap;

// Each lookup orders a shape's pages by stride or used bytes, then newest first.
type Candidate = (usize, Reverse<u64>);
// Extent::allocate aligns every payload to at least SLAB and reserves either
// zero or one slab of ownership headroom. Over-aligned requests still check
// the actual address in `fit`.
type PageIndex = BTreeMap<Candidate, PagePointer>;
type Shapes = [PageIndex; 2];

#[derive(Default)]
pub(super) struct DedicatedCache {
    /// Empty pages with resident backing, keyed by (zero, newest first). A retained page's backing is not touched until it is removed,
    /// so the two indexes below stay exact.
    retained: PageIndex,
    /// Retained pages by backing prefix, then by their original stride.
    by_born: Shapes,
    /// Retained pages whose extent has not grown, by shape, then by used
    /// bytes, newest first among equal sizes.
    ungrown: Shapes,
    next_retained: u64,
    pub(super) retained_bytes: usize,
    /// Backing that can be resident in live mappings, including reuse slack.
    demand: usize,
    peak_demand: usize,
}

impl DedicatedCache {
    /// Drain retained pages in eviction order when the heap closes.
    pub(super) fn into_pages(self) -> impl Iterator<Item = PagePointer> {
        self.retained.into_values().rev()
    }

    /// When backing grows, return older stock above the live high-water mark.
    /// Reusing a reservation can bring back a later phase of the same
    /// workload, so leave room for its other extents.
    #[inline(never)]
    pub(super) fn add_live(
        &mut self,
        from: usize,
        to: usize,
        grew: bool,
        reused_reservation: bool,
    ) {
        self.demand = self.demand - from + to;
        self.peak_demand = self.peak_demand.max(self.demand);
        if !grew {
            return;
        }
        let margin = if reused_reservation {
            (self.peak_demand / 6).min(DEDICATED_REUSE_MARGIN)
        } else {
            0
        };
        while !self.retained.is_empty()
            && self.demand + self.retained_bytes > self.peak_demand + margin
        {
            let oldest = self.remove_oldest().unwrap();
            self.purge(oldest);
        }
    }

    pub(super) fn take(&mut self, class: Class) -> Option<PagePointer> {
        let needed = class.stride.checked_next_multiple_of(page_bytes())?;
        // Preserve the reservation for a repeated growth sequence: the newest
        // fitting page born for this stride. Otherwise only extents that have
        // not grown since their last purge can serve a different starting
        // size. Among those, take the smallest resident fit (the newest of
        // equal sizes), so buffers that cycle through varying sizes keep
        // reusing their warm extents instead of evicting them for fresh ones.
        // Both are found through the indexes, not by scanning every page.
        let first_shape = usize::from(own_prefix(class.kind) != 0);
        let candidate = fitting_key(
            &self.by_born[first_shape..],
            class.stride,
            class.stride,
            class,
            needed,
        )
        .or_else(|| {
            // Largest used size whose integer quotient by the waste factor is <= needed.
            let largest = needed
                .saturating_mul(DEDICATED_REUSE_WASTE)
                .saturating_add(DEDICATED_REUSE_WASTE - 1);
            fitting_key(&self.ungrown[first_shape..], needed, largest, class, needed)
        })?;
        let page = self.remove_retained(candidate.1);
        // SAFETY: the page has been taken off the cache and has no live slots.
        unsafe {
            let header = page.as_ref();
            let payload = (*header.slots.get()).first;
            let backing = header.backing.dedicated();
            if backing.extend(payload, class.stride) {
                Some(page)
            } else {
                Page::destroy(page);
                None
            }
        }
    }

    pub(super) fn return_to_pool(&mut self, page: PagePointer) {
        // SAFETY: this heap owns the empty mapping until it reaches the pool.
        let bytes = unsafe {
            let page = page.as_ref();
            page.backing.dedicated().backed((*page.slots.get()).first)
        };
        self.demand -= bytes;
        self.purge(page);
    }

    /// Move an emptied page's backing from live demand to retained stock.
    pub(super) fn retain(&mut self, page: PagePointer) {
        // SAFETY: this heap owns the empty page, its mapping and its key.
        let bytes = unsafe {
            let page = page.as_ref();
            page.backing.dedicated().backed((*page.slots.get()).first)
        };
        self.demand -= bytes;
        self.retained_bytes += bytes;
        let seq = Reverse(self.next_retained);
        self.next_retained += 1;
        self.retained.insert((0, seq), page);
        let (born, shape, used, grown) = Self::retained_key(page);
        self.by_born[shape].insert((born, seq), page);
        if !grown {
            self.ungrown[shape].insert((used, seq), page);
        }
    }

    /// A retained page's index keys: its backing's born stride, its shape,
    /// its used bytes and whether its extent grew.
    fn retained_key(page: PagePointer) -> (usize, usize, usize, bool) {
        // SAFETY: this heap owns the empty page and its mapping.
        let (backing, payload) = unsafe {
            let page = page.as_ref();
            (page.backing.dedicated(), (*page.slots.get()).first)
        };
        let shape = usize::from(backing.headroom(payload) != 0);
        (
            backing.born.get(),
            shape,
            backing.used.get(),
            backing.grown.get(),
        )
    }

    pub(super) fn remove_oldest(&mut self) -> Option<PagePointer> {
        let (&(_, seq), _) = self.retained.last_key_value()?;
        Some(self.remove_retained(seq))
    }

    fn remove_retained(&mut self, seq: Reverse<u64>) -> PagePointer {
        let page = self.retained.remove(&(0, seq)).unwrap();
        let (born, shape, used, grown) = Self::retained_key(page);
        self.by_born[shape].remove(&(born, seq));
        if !grown {
            self.ungrown[shape].remove(&(used, seq));
        }
        // SAFETY: this heap exclusively owns the removed empty page.
        self.retained_bytes -= unsafe {
            let page = page.as_ref();
            page.backing.dedicated().backed((*page.slots.get()).first)
        };
        page
    }

    pub(super) fn purge(&mut self, page: PagePointer) {
        // SAFETY: the page is empty and detached from the retained index.
        // Destroying it discards its pages and returns its granules to the arena.
        unsafe { Page::destroy(page) };
    }
}

/// Both indexes order by size and newest first. Each shape contributes its
/// first aligned candidate in the requested interval.
#[inline(never)]
fn fitting_key(
    indexes: &[PageIndex],
    min: usize,
    max: usize,
    class: Class,
    needed: usize,
) -> Option<Candidate> {
    let fit = |page: PagePointer| {
        // SAFETY: the heap owns these empty pages and their mappings.
        let (backing, payload) = unsafe {
            let page = page.as_ref();
            (page.backing.dedicated(), (*page.slots.get()).first)
        };
        let extent = backing.extent(payload);
        extent >= needed
            && payload.addr().get() & (class.align - 1) == 0
            && backing.headroom(payload) >= own_prefix(class.kind)
    };
    indexes
        .iter()
        .filter_map(|index| {
            index
                .range((min, Reverse(u64::MAX))..)
                .take_while(|((size, _), _)| *size <= max)
                .find(|(_, page)| fit(**page))
                .map(|(key, _)| *key)
        })
        .min()
}
