//! Exact small ids for the identities one admission compares.
//!
//! The binding check asks two questions of every member and slot identity:
//! is this slot's identity the identity of the member it binds, and is any
//! identity bound to two different targets. Both need exact identity
//! equality. An interner keyed by the full `Identity` answers them with one
//! integer: two identities get the same id exactly when they are equal.
//!
//! A dev session keeps one interner beside its frame facts, so a replayed
//! body brings the ids it was given when it was first decoded. An id is
//! never reused while the interner lives, and the interner is dropped only
//! together with every fact that holds one of its ids.
use crate::fast_map::FxHashMap;
use hirsel_core_ir::Identity;
use std::sync::{Arc, Mutex};

pub(crate) type IdentityId = u32;

/// The ids of a body's own identity and of each of its function slots, in
/// slot order.
#[derive(Clone, Debug)]
pub(crate) struct IdentityIds {
    pub(crate) body: IdentityId,
    pub(crate) slots: Arc<[IdentityId]>,
}

#[derive(Default)]
pub(crate) struct Interner {
    ids: FxHashMap<Identity, IdentityId>,
}

impl Interner {
    pub(crate) fn len(&self) -> usize {
        self.ids.len()
    }

    pub(crate) fn intern(&mut self, identity: &Identity) -> IdentityId {
        if let Some(&id) = self.ids.get(identity) {
            return id;
        }
        // Rows are never removed, so the next id is the row count. The
        // session drops the interner long before it could reach u32::MAX
        // (see `SharedInterner::outgrown`).
        let id = IdentityId::try_from(self.ids.len()).expect("interner rows fit u32");
        self.ids.insert(identity.clone(), id);
        id
    }
}

/// One interner shared by a session's previous and next frame facts.
#[derive(Clone, Default)]
pub(crate) struct SharedInterner(Arc<Mutex<Interner>>);

impl SharedInterner {
    pub(crate) fn lock(&self) -> std::sync::MutexGuard<'_, Interner> {
        self.0.lock().unwrap_or_else(|poison| poison.into_inner())
    }

    /// Identities that left the closure keep their rows. Once the rows
    /// outgrow the identities this admission used by more than a
    /// generation, the session starts over with fresh facts and ids.
    pub(crate) fn outgrown(&self, live: usize) -> bool {
        self.lock().len() > live.saturating_mul(2) + crate::GENERATION_ROWS
    }
}
