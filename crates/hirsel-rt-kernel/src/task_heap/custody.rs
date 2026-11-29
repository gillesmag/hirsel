use super::release::page_of;
use super::*;
use crate::custody::{Ledger, Release};
use std::sync::Weak;

impl Page {
    /// # Safety
    /// The caller owns this live slot and supplies its exact charge and destructor.
    pub unsafe fn own_raw(payload: NonNull<u8>, charge: u64, release: Release) {
        // SAFETY: caller owns live slot storage.
        let page = unsafe { page_of(payload).as_ref() };
        if let Some(ledger) = &page.heap.raw_storage {
            // SAFETY: the slot and its destructor are supplied by the owning allocation.
            unsafe { record_slot(ledger, payload, charge, release) };
        }
    }

    /// A raw heap-backed message now belongs to an independently retained cell.
    /// # Safety
    /// The caller transfers custody of a live slot to the retained cell.
    pub unsafe fn take_raw(payload: NonNull<u8>) {
        unsafe { page_of(payload).as_ref().forget_raw(payload) };
    }

    pub fn forget_raw(&self, payload: NonNull<u8>) {
        if let Some(ledger) = &self.heap.raw_storage {
            remove_slot(ledger, payload);
        }
    }
}

#[inline(never)]
unsafe fn record_slot(
    ledger: &Weak<dyn Ledger>,
    payload: NonNull<u8>,
    charge: u64,
    release: Release,
) {
    if let Some(ledger) = ledger.upgrade() {
        // SAFETY: the caller transfers this slot's reclamation record.
        unsafe { ledger.insert(payload.as_ptr().expose_provenance(), charge, release) };
    }
}

#[inline(never)]
fn remove_slot(ledger: &Weak<dyn Ledger>, payload: NonNull<u8>) {
    if let Some(ledger) = ledger.upgrade() {
        ledger.remove(payload.addr().get());
    }
}
