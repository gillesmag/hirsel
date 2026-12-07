//! Custody of guest storage that a contained worker can abandon.
use std::{
    collections::BTreeMap,
    ptr::NonNull,
    sync::{Arc, Mutex},
};

pub type Release = unsafe fn(NonNull<u8>, u64);

/// Only a contained execution constructs this ledger. A page keeps a weak
/// reference so an outstanding slot cannot keep a stopped execution alive.
pub trait Ledger: Send + Sync {
    /// # Safety
    /// The allocation is live and exclusively registered here until removal or reclaim.
    /// Its release function must accept the address and logical charge after quiescence.
    unsafe fn insert(&self, address: usize, charge: u64, release: Release);
    fn remove(&self, address: usize);
    fn park(&self) -> bool;
    /// # Safety
    /// All workers that could still use registered storage have quiesced.
    unsafe fn reclaim(&self);
}

struct RawStorage<F> {
    owners: Mutex<BTreeMap<usize, (u64, Release)>>,
    purge: F,
}

/// Install the heap's orphaned-page drain after the last registered release.
pub fn new_ledger(purge: impl Fn() + Send + Sync + 'static) -> Arc<dyn Ledger> {
    Arc::new(RawStorage {
        owners: Mutex::default(),
        purge,
    })
}

impl<F: Fn() + Send + Sync> Ledger for RawStorage<F> {
    unsafe fn insert(&self, address: usize, charge: u64, release: Release) {
        self.owners
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(address, (charge, release));
    }

    fn remove(&self, address: usize) {
        self.owners
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&address);
    }

    fn park(&self) -> bool {
        let mut owners = self
            .owners
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if owners.is_empty() {
            *owners = BTreeMap::new();
            return true;
        }
        false
    }

    unsafe fn reclaim(&self) {
        loop {
            let entry = self
                .owners
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .pop_first();
            let Some((address, (charge, release))) = entry else {
                break;
            };
            #[expect(clippy::unwrap_used, reason = "owner keys are payload addresses")]
            let payload = NonNull::new(std::ptr::with_exposed_provenance_mut(address)).unwrap();
            // SAFETY: all workers have left. Normal release or conversion into
            // native custody removed its entry before publishing the slot.
            unsafe { release(payload, charge) };
        }
        (self.purge)();
    }
}
