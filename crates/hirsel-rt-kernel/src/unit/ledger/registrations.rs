//! The receiving Unit pins a connection until its arrivals have been taken or dropped.
use super::{ConnCore, UnitCtx};
use std::{ptr::NonNull, sync::Arc};

impl UnitCtx {
    pub(super) fn insert_connection(&mut self, core: Arc<ConnCore>) {
        if self.first_connection.is_none() {
            self.first_connection = Some(core);
        } else {
            self.retention()
                .other_connections
                .insert(Arc::as_ptr(&core).addr(), core);
        }
    }

    pub(super) fn remove_connection(&mut self, key: usize) {
        if self
            .first_connection
            .as_ref()
            .is_some_and(|core| Arc::as_ptr(core).addr() == key)
        {
            self.first_connection = None;
        } else if let Some(retained) = &mut self.retained {
            retained.other_connections.remove(&key);
        }
    }

    pub fn inbox_handle(&self, key: usize) -> Option<NonNull<()>> {
        let core = self
            .first_connection
            .as_ref()
            .filter(|core| Arc::as_ptr(core).addr() == key)
            .or_else(|| self.retained.as_ref()?.other_connections.get(&key))?;
        core.has_guest_inbox()
            .then(|| NonNull::from(&**core).cast())
    }
}
