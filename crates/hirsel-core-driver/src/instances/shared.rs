//! The instances a request materialised and the view imports it resolved,
//! shared by its walks.
use super::*;
use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};

/// An instance by identity, definition record, target and representation:
/// everything its materialisation and its view imports read.
pub(super) type ShareKey = (
    Identity,
    Option<ContentHash>,
    hirsel_core_layout::BuildTarget,
    bool,
);

/// A test request walks each test from its own entry, and every test that
/// reaches an instance before an earlier test's link has recorded it would
/// otherwise read and decode its body again. An instance is held from its
/// first materialisation until its record is written, after which every walk
/// loads the record; its view imports, a few rows, are held for the request.
/// Never holds a decoded body.
#[derive(Default)]
pub(crate) struct Shared {
    instances: Once<Materialised>,
    views: Once<Views>,
}

impl Shared {
    pub(super) fn instance(
        &self,
        key: Option<&ShareKey>,
        make: impl FnOnce() -> Result<Materialised, InstanceStop>,
    ) -> Result<Materialised, InstanceStop> {
        match key {
            // Each walk decodes into its own cache, which goes with its walk.
            Some(key) => self.instances.get_or(key, make).map(|made| made.unshared()),
            None => make(),
        }
    }

    pub(super) fn views(
        &self,
        key: Option<&ShareKey>,
        resolve: impl FnOnce() -> Result<Views, InstanceStop>,
    ) -> Result<Views, InstanceStop> {
        match key {
            Some(key) => self.views.get_or(key, resolve),
            None => resolve(),
        }
    }

    /// The instance's record is written: later walks load it instead.
    pub(crate) fn recorded(&self, identity: &Identity) {
        self.instances.forget(identity);
    }
}

type Slot<V> = Arc<Mutex<Option<V>>>;
type Variant = (Option<ContentHash>, hirsel_core_layout::BuildTarget, bool);

/// Each key's value, made by the first caller while later callers of the
/// same key wait for it, so tests walking side by side make it once.
struct Once<V>(Mutex<HashMap<Identity, HashMap<Variant, Slot<V>>>>);

impl<V> Default for Once<V> {
    fn default() -> Self {
        Self(Mutex::default())
    }
}

impl<V: Clone> Once<V> {
    fn get_or<E>(&self, key: &ShareKey, make: impl FnOnce() -> Result<V, E>) -> Result<V, E> {
        let (identity, own, target, compact) = key;
        let slot = {
            let mut slots = self.0.lock().unwrap_or_else(PoisonError::into_inner);
            let variants = slots.entry(identity.clone()).or_default();
            Arc::clone(variants.entry((*own, *target, *compact)).or_default())
        };
        let mut slot = slot.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(value) = &*slot {
            return Ok(value.clone());
        }
        let value = make()?;
        *slot = Some(value.clone());
        Ok(value)
    }

    fn forget(&self, identity: &Identity) {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(identity);
    }
}
