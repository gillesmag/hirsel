//! The instances a request materialised and the view imports it resolved,
//! shared by its walks.
use super::*;
use std::collections::HashMap;
use std::sync::{Mutex, PoisonError, Weak};

/// An instance by identity, definition record and target: everything its
/// materialisation and its view imports read.
pub(super) type ShareKey = (
    Identity,
    Option<ContentHash>,
    hirsel_core_layout::BuildTarget,
);

/// Every walk on one checked product shares compact materialised recipes and
/// one encoded body buffer per PROG-10 body digest. When an instance record is
/// written its recipe entry is dropped and later walks load the record; its
/// view imports, a few rows, are held for the request. Never holds a decoded
/// body.
#[derive(Default)]
pub(crate) struct Shared {
    instances: Once<Materialised>,
    views: Once<Views>,
    closures: Mutex<HashMap<ContentHash, Weak<hirsel_core_ir::Closure>>>,
    bodies: Mutex<HashMap<ContentHash, Weak<super::code::Storage>>>,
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
                    if let Some(closures) = Arc::get_mut(&mut made.closures) {
                        self.share_closures(closures);
                    }
                    made.code = self.intern_body(made.body, made.code);
                    Ok(made)
                })
                .map(|made| made.unshared()),
            None => {
                let mut made = make()?;
                made.code = self.intern_body(made.body, made.code);
                Ok(made)
            }
        }
    }

    /// Share one encoded body slice per PROG-10 body digest across every unit
    /// and identity in the request.
    pub(super) fn intern_body(&self, digest: ContentHash, code: BodyCode) -> BodyCode {
        let mut bodies = self.bodies.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(shared) = bodies.get(&digest).and_then(Weak::upgrade) {
            return BodyCode(shared);
        }
        bodies.insert(digest, Arc::downgrade(&code.0));
        code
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

    /// Memoized recipes hold their child closures until emission. Intern the
    /// closures before storing a recipe, since the walk only interns the
    /// copies it merges into its own instance table.
    fn share_closures(&self, child_closures: &mut [Arc<hirsel_core_ir::Closure>]) {
        let mut closures = self.closures.lock().unwrap_or_else(PoisonError::into_inner);
        for closure in child_closures {
            let slot = closures.entry(closure.hash).or_default();
            if let Some(shared) = slot.upgrade() {
                *closure = shared;
            } else {
                *slot = Arc::downgrade(closure);
            }
        }
    }

    /// Drop dead weak closure and body entries once a walk or emit completes.
    pub(crate) fn prune(&self) {
        let mut closures = self.closures.lock().unwrap_or_else(PoisonError::into_inner);
        closures.retain(|_, weak| weak.strong_count() > 0);
        closures.shrink_to_fit();
        drop(closures);
        let mut bodies = self.bodies.lock().unwrap_or_else(PoisonError::into_inner);
        bodies.retain(|_, weak| weak.strong_count() > 0);
        bodies.shrink_to_fit();
        drop(bodies);
        self.instances.shrink();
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
type Variant = (Option<ContentHash>, hirsel_core_layout::BuildTarget);

enum Variants<V> {
    One(Variant, Slot<V>),
    Many(Vec<(Variant, Slot<V>)>),
}

impl<V> Variants<V> {
    fn slot(&mut self, variant: Variant) -> Slot<V> {
        match self {
            Self::One(existing, slot) if *existing == variant => Arc::clone(slot),
            Self::One(existing, slot) => {
                let first = (*existing, Arc::clone(slot));
                let next = Slot::default();
                *self = Self::Many(vec![first, (variant, Arc::clone(&next))]);
                next
            }
            Self::Many(entries) => {
                if let Some((_, slot)) = entries.iter().find(|(v, _)| *v == variant) {
                    return Arc::clone(slot);
                }
                let next = Slot::default();
                entries.push((variant, Arc::clone(&next)));
                next
            }
        }
    }
}

/// Each key's value, made by the first caller while later callers of the
/// same key wait for it, so tests walking side by side make it once.
struct Once<V>(Mutex<HashMap<Identity, Variants<V>>>);

impl<V> Default for Once<V> {
    fn default() -> Self {
        Self(Mutex::default())
    }
}

impl<V: Clone> Once<V> {
    fn get_or<E>(&self, key: &ShareKey, make: impl FnOnce() -> Result<V, E>) -> Result<V, E> {
        let (identity, own, target) = key;
        let variant = (*own, *target);
        let slot = {
            let mut slots = self.0.lock().unwrap_or_else(PoisonError::into_inner);
            match slots.get_mut(identity) {
                Some(variants) => variants.slot(variant),
                None => {
                    let slot = Slot::default();
                    slots.insert(identity.clone(), Variants::One(variant, Arc::clone(&slot)));
                    slot
                }
            }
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

    fn shrink(&self) {
        let mut slots = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if slots.len() * 4 <= slots.capacity() {
            slots.shrink_to_fit();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Shared;
    use hirsel_core_ids::ContentHash;
    use hirsel_core_ir::Closure;
    use std::sync::Arc;

    #[test]
    fn intern_closure_shares_equal_closures_and_prunes_dead_entries() {
        let shared = Shared::default();
        let first = Arc::new(Closure::new(Vec::new(), Vec::new(), Vec::new()));
        let second = Arc::new(Closure::new(Vec::new(), Vec::new(), Vec::new()));
        assert!(!Arc::ptr_eq(&first, &second));

        let a = shared.intern_closure(Arc::clone(&first));
        let b = shared.intern_closure(second);
        assert!(Arc::ptr_eq(&a, &first));
        assert!(Arc::ptr_eq(&a, &b));

        drop(first);
        drop(a);
        drop(b);
        shared.prune();
        assert!(shared.closures.lock().unwrap().is_empty());
    }

    #[test]
    fn intern_body_shares_equal_digests_and_prunes_dead_entries() {
        let shared = Shared::default();
        let digest = ContentHash::of_bytes(b"body");
        let first: Arc<[u8]> = Arc::from(b"HIRBODY\0\0\0payload".as_slice());
        let second: Arc<[u8]> = Arc::from(b"HIRBODY\0\0\0payload".as_slice());
        assert!(!Arc::ptr_eq(&first, &second));

        let a = shared.intern_body(digest, first.clone().into());
        let b = shared.intern_body(digest, second.into());
        assert!(Arc::ptr_eq(&a.shared(), &first));
        assert!(Arc::ptr_eq(&a.0, &b.0));

        drop(first);
        drop(a);
        drop(b);
        shared.prune();
        assert!(shared.bodies.lock().unwrap().is_empty());
    }

    #[test]
    fn resident_callers_retain_one_copy_of_a_generic_argument() {
        use crate::{Driver, Meter, tests::request, working_sets};
        use hirsel_core_ids::DefPath;

        // Resident mode and the materialisation memo belong to the process.
        if hirsel_test_platform::process::run_isolated(std::thread::current().name().unwrap()) {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let source = "
type Pair { a: u64, b: u64 }
fn id[T](take x: T) -> T { x }
fn first() -> u64 { let p = id(Pair(a: 1u64, b: 2u64)); p.a }
fn second() -> u64 { let p = id(Pair(a: 3u64, b: 4u64)); p.b }
fn both() -> u64 { first() + second() }
";
        let id = DefPath::from_full("app@1/main/id").unwrap();
        let entry = DefPath::from_full("app@1/main/both").unwrap();
        working_sets::serve(|| {
            let product = Driver::new(hirsel_compiler_id::IDENTITY)
                .check(request(source, dir.path()), &mut Meter::new(false))
                .unwrap();
            product
                .reachable(&entry, crate::InstanceLimit::fixed(1024))
                .unwrap()
                .require()
                .unwrap();
        });
        let mut held = Vec::new();
        working_sets::MATERIALISED.each(|made| {
            for (_, identity) in made
                .externals
                .iter()
                .filter(|(_, identity)| identity.definition == id)
            {
                let pair_hash = identity.closures[0];
                if let Some(closure) = made.closures.iter().find(|c| c.hash == pair_hash) {
                    held.push(Arc::clone(closure));
                }
            }
        });
        assert_eq!(held.len(), 2);
        assert!(
            Arc::ptr_eq(&held[0], &held[1]),
            "each caller retained its own Pair closure"
        );
    }

    #[test]
    fn records_free_walks_share_materialised_bodies_across_units_in_one_request() {
        use crate::{Driver, Meter, tests::request};
        use hirsel_core_ids::DefPath;

        let dir = tempfile::tempdir().unwrap();
        let source = "\
fn shared_helper(x: u64) -> u64 { x + 1u64 }
fn first() -> u64 { shared_helper(1u64) }
fn second() -> u64 { shared_helper(2u64) }
";
        let product = Driver::new(hirsel_compiler_id::IDENTITY)
            .check(request(source, dir.path()), &mut Meter::new(false))
            .unwrap();
        assert!(product.accepted());
        let first = DefPath::from_full("app@1/main/first").unwrap();
        let second = DefPath::from_full("app@1/main/second").unwrap();
        let helper = hirsel_core_ir::Identity::plain(
            DefPath::from_full("app@1/main/shared_helper").unwrap(),
        );
        let r1 = product
            .reachable(&first, crate::InstanceLimit::fixed(1024))
            .unwrap();
        let r2 = product
            .reachable(&second, crate::InstanceLimit::fixed(1024))
            .unwrap();
        assert!(r1.is_compact() && r2.is_compact());
        assert!(!r1.has_decoded_modules() && !r2.has_decoded_modules());
        let b1 = r1.materialized.get(&helper);
        let b2 = r2.materialized.get(&helper);
        assert!(Arc::ptr_eq(&b1.code.0, &b2.code.0));
        assert!(Arc::ptr_eq(&b1.pass, &b2.pass));
    }
}
