//! Loader-owned references carried by guest words. Host RawCode and CauseDataRef
//! own their own counts. A normal guest drop or transfer removes its count here.
use crate::cause_data::CauseData;
use crate::code::ops;

use std::{
    collections::BTreeMap,
    sync::{Mutex, OnceLock},
};

#[derive(Clone, Copy, Eq, Ord, PartialEq, PartialOrd)]
pub enum Owner {
    Code,
    Slot,
    Literal,
}

type Owners = Mutex<BTreeMap<(Owner, usize), usize>>;

trait References: Send + Sync {
    fn acquire(&self, key: (Owner, usize));
    fn transfer(&self, key: (Owner, usize));
    fn park(&mut self);
    fn release_stopped(&mut self);
}

#[derive(Default)]
pub(crate) struct GuestOwners(OnceLock<Box<dyn References>>);

impl GuestOwners {
    pub const fn new() -> Self {
        Self(OnceLock::new())
    }

    pub fn park(&mut self) {
        if let Some(owners) = self.0.get_mut() {
            owners.park();
        }
    }

    pub fn release_stopped(&mut self) {
        if let Some(owners) = self.0.get_mut() {
            owners.release_stopped();
        }
    }
}

impl References for Owners {
    fn acquire(&self, key: (Owner, usize)) {
        *self
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .entry(key)
            .or_default() += 1;
    }

    fn transfer(&self, key: (Owner, usize)) {
        let mut owners = self
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(count) = owners.get_mut(&key) {
            *count -= 1;
            if *count == 0 {
                owners.remove(&key);
            }
        }
    }

    fn park(&mut self) {
        let owners = self
            .get_mut()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if owners.is_empty() {
            *owners = BTreeMap::new();
        }
    }

    fn release_stopped(&mut self) {
        for ((owner, address), count) in std::mem::take(
            self.get_mut()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        ) {
            let pointer = std::ptr::with_exposed_provenance_mut(address);
            for _ in 0..count {
                // SAFETY: each entry owns a reference retained by the guest.
                // The generation has no worker or admitted ABI call left.
                unsafe {
                    match owner {
                        #[expect(clippy::unwrap_used, reason = "entries follow ops installation")]
                        Owner::Code => (ops().unwrap().code_drop)(pointer),
                        #[expect(clippy::unwrap_used, reason = "entries follow ops installation")]
                        Owner::Slot => (ops().unwrap().slot_drop)(pointer),
                        Owner::Literal => CauseData::release(pointer.cast()),
                    }
                }
            }
        }
    }
}

impl Owner {
    /// # Safety
    /// A non-null pointer transfers a live guest reference of the indicated kind.
    pub unsafe fn acquire<T>(self, p: *const T) {
        if !p.is_null()
            && let Some(generation) = crate::execution::Generation::current()
        {
            let owners = generation
                .guest_owners
                .0
                .get_or_init(|| Box::<Owners>::default());
            owners.acquire((self, p.expose_provenance()));
        }
    }

    pub fn transfer<T>(self, p: *const T) {
        if let Some(owners) =
            crate::execution::Generation::current().and_then(|g| g.guest_owners.0.get())
        {
            owners.transfer((self, p.addr()));
        }
    }
}
