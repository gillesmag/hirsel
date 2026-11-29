//! The receiving Unit's index of open connections.
use super::{ConnCore, UnitCtx};
use std::{collections::HashMap, ptr::NonNull, sync::Arc};

/// The ledger pins the arrival slots and the language runtime registers the
/// inbox waiting on those slots. Both use the same owner-local entry.
struct Registration {
    core: Arc<ConnCore>,
    handle: Option<NonNull<()>>,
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
        let entry = Registration { core, handle: None };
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
        self.connections
            .first
            .as_ref()
            .filter(|entry| entry.key() == key)
            .or_else(|| self.connections.others.as_ref()?.get(&key))?
            .handle
    }

    pub fn set_inbox_handle(&mut self, key: usize, handle: Option<NonNull<()>>) {
        let entries = &mut self.connections;
        let entry = entries
            .first
            .as_mut()
            .filter(|entry| entry.key() == key)
            .or_else(|| entries.others.as_mut()?.get_mut(&key))
            .expect("inbox belongs to this Unit");
        entry.handle = handle;
    }
}
