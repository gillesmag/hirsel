#![expect(
    clippy::unwrap_used,
    reason = "unit-check fixture: a broken list fails the check"
)]
use super::*;
use std::collections::HashSet;
impl Heap {
    /// # Safety
    /// The fixture has exclusive custody of the open heap and its page lists.
    pub unsafe fn check_lists(&self) {
        let mut local = Local(self);
        let state = local.pages().unwrap();
        let mut seen = HashSet::new();
        let firsts = state
            .heads
            .iter()
            .flatten()
            .flatten()
            .map(|&page| (page, true));
        let filed = state.partial.values().map(|&page| (page, false));
        for (first, current) in firsts.chain(filed) {
            let mut previous = None;
            let mut at = Some(first);
            while let Some(page) = at {
                assert!(seen.insert(page), "a page is listed twice");
                // SAFETY: the heap lock owns every listed page's slots.
                let slots = unsafe { &*page.as_ref().slots.get() };
                assert_eq!(slots.previous, previous, "a broken back link");
                let leads = current && previous.is_none();
                assert_eq!(slots.head, leads, "a stale head mark");
                assert!(
                    slots.live < slots.limit || leads,
                    "a full page behind the head"
                );
                previous = at;
                at = slots.next;
            }
        }
    }
    pub fn retained_bytes(&self) -> usize {
        self.cache()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .dedicated
            .retained_bytes
    }
}
impl Page {
    /// # Safety
    /// The fixture owns an open heap with this live slab page.
    pub unsafe fn slot_state(&self) -> (bool, bool) {
        let slots = unsafe { &*self.slots.get() };
        (slots.live == slots.limit, slots.head)
    }
    /// # Safety
    /// The fixture owns the dedicated block and retains the mapping while inspecting it.
    pub unsafe fn dedicated_span(&self) -> (NonNull<u8>, usize) {
        self.backing.dedicated().raw_span()
    }
}
