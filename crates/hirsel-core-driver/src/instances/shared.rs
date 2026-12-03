//! The instances a request materialised and the view imports it resolved,
//! shared by its walks.
use super::*;
use std::collections::HashMap;
use std::sync::{Mutex, PoisonError, Weak};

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
    closures: Mutex<HashMap<ContentHash, Weak<hirsel_core_ir::Closure>>>,
}

impl Shared {
    pub(super) fn instance(
        &self,
        key: Option<&ShareKey>,
        make: impl FnOnce() -> Result<Materialised, InstanceStop>,
    ) -> Result<Materialised, InstanceStop> {
        match key {
            // Each walk decodes into its own cache, which goes with its walk.
            Some(key) => self
                .instances
                .get_or(key, || {
                    let mut made = make()?;
                    self.share_closures(&mut made.children);
                    Ok(made)
                })
                .map(|made| made.unshared()),
            None => make(),
        }
    }

    /// Share one `Arc<Closure>` per content hash across memoized recipes and
    /// concurrent walk frontiers so identical type closures are never held twice.
    pub(super) fn intern_closure(
        &self,
        closure: Arc<hirsel_core_ir::Closure>,
    ) -> Arc<hirsel_core_ir::Closure> {
        let mut closures = self.closures.lock().unwrap_or_else(PoisonError::into_inner);
        let slot = closures.entry(closure.hash).or_default();
        if let Some(shared) = slot.upgrade() {
            shared
        } else {
            *slot = Arc::downgrade(&closure);
            closure
        }
    }

    /// Memoized recipes hold their children until emission. Intern the
    /// closures before storing a recipe, since the walk only interns the
    /// copies it merges into its own instance table.
    fn share_closures(&self, children: &mut [Child]) {
        let mut closures = self.closures.lock().unwrap_or_else(PoisonError::into_inner);
        for closure in children.iter_mut().flat_map(|child| &mut child.closures) {
            let slot = closures.entry(closure.hash).or_default();
            if let Some(shared) = slot.upgrade() {
                *closure = shared;
            } else {
                *slot = Arc::downgrade(closure);
            }
        }
    }

    /// Drop dead weak closure entries once a walk completes.
    pub(super) fn prune_closures(&self) {
        let mut closures = self.closures.lock().unwrap_or_else(PoisonError::into_inner);
        closures.retain(|_, weak| weak.strong_count() > 0);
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

#[cfg(test)]
mod tests {
    use super::Shared;
    use hirsel_core_ir::Closure;
    use std::sync::Arc;

    #[test]
    fn intern_closure_shares_equal_closures_and_prunes_dead_entries() {
        let shared = Shared::default();
        let first = Arc::new(Closure::new(Vec::new()));
        let second = Arc::new(Closure::new(Vec::new()));
        assert!(!Arc::ptr_eq(&first, &second));

        let a = shared.intern_closure(Arc::clone(&first));
        let b = shared.intern_closure(second);
        assert!(Arc::ptr_eq(&a, &first));
        assert!(Arc::ptr_eq(&a, &b));

        drop(first);
        drop(a);
        drop(b);
        shared.prune_closures();
        assert!(shared.closures.lock().unwrap().is_empty());
    }
}
