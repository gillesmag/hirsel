//! The receiving Unit's index of open connections.
use super::{ConnCore, UnitCtx};
use std::{collections::HashMap, ptr::NonNull, sync::Arc};

/// The ledger pins the arrival slots and the language runtime registers the
/// inbox waiting on those slots. Both use the same owner-local entry.
struct Registration {
    core: Arc<ConnCore>,
}

impl Registration {
    fn key(&self) -> usize {
        Arc::as_ptr(&self.core).addr()
    }
}

#[derive(Default)]
pub(super) struct Connections {
    first: Option<Registration>,
    others: Option<Box<HashMap<usize, Registration>>>,
}

impl Connections {
    pub(super) fn insert(&mut self, core: Arc<ConnCore>) {
        let entry = Registration { core };
        if self.first.is_none() {
            self.first = Some(entry);
        } else {
            self.others
                .get_or_insert_with(Box::default)
                .insert(entry.key(), entry);
        }
    }

    pub(super) fn remove(&mut self, key: usize) {
        if self.first.as_ref().is_some_and(|entry| entry.key() == key) {
            self.first = None;
        } else if let Some(others) = &mut self.others {
            others.remove(&key);
            if others.is_empty() {
                self.others = None;
            }
        }
    }
}

impl UnitCtx {
    pub fn inbox_handle(&self, key: usize) -> Option<NonNull<()>> {
        let entry = self
            .connections
            .first
            .as_ref()
            .filter(|entry| entry.key() == key)
            .or_else(|| self.connections.others.as_ref()?.get(&key))?;
        // Only a language connection has a guest handle. Cleaning takes the
        // charge before retiring the registration and pumping the release.
        entry
            .core
            .has_guest_inbox()
            .then(|| NonNull::from(&*entry.core).cast())
    }
}
