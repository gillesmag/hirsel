use super::{Bindings, Known, Target, Work, origins};
use crate::ContentHash;
use hirsel_core_ir::{FuncId, Identity, Module};
use rustc_hash::FxHashMap;
use std::cell::RefCell;

pub(super) type Targets = RefCell<FxHashMap<(usize, FuncId), Callable>>;

#[derive(Clone, Copy)]
pub(super) struct Callable {
    pub(super) code: ContentHash,
    pub(super) original: Option<Target>,
    pub(super) body: Option<Target>,
    pub(super) is_variant: bool,
}

// Collection only appends function rows. Rows and units appended by
// specialization are outside the original table and use the live module.
pub(super) fn original_identity(
    identities: &[Vec<Identity>],
    module: &Module,
    unit: usize,
    f: FuncId,
) -> Identity {
    identities
        .get(unit)
        .and_then(|rows| rows.get(f.index()))
        .cloned()
        .unwrap_or_else(|| module.identity(module.functions[f.index()].instance))
}

impl Work<'_, '_> {
    /// The semantic instance of `f` in `unit`.
    fn identity(&self, unit: usize, f: FuncId) -> Identity {
        original_identity(self.identities, &self.modules[unit], unit, f)
    }
    pub(super) fn instance(&self, t: Target) -> Identity {
        self.identity(t.unit, t.function)
    }
    pub(super) fn known(&self, unit: usize, f: FuncId) -> Option<Known> {
        let callable = self.callable(unit, f);
        let t = callable.body?;
        Some(Known {
            owner: self.owners[t.unit],
            instance: self.identity(unit, f),
            code: callable.code,
        })
    }
    pub(super) fn resolve(
        &self,
        unit: usize,
        bindings: &Bindings,
        origin: Option<origins::Origin>,
    ) -> Option<Known> {
        match origin? {
            origins::Origin::Function(f) => self.known(unit, f),
            origins::Origin::Parameter(p, k) => bindings.get(&(p, k)).cloned(),
        }
    }

    pub(super) fn callable(&self, unit: usize, f: FuncId) -> Callable {
        *self
            .callables
            .borrow_mut()
            .entry((unit, f))
            .or_insert_with(|| {
                let instance = self.identity(unit, f);
                let variant = self.modules[unit].code_variants.get(&f).copied();
                let code = variant.unwrap_or_else(|| instance.digest());
                Callable {
                    code,
                    original: self.originals.get(&instance).copied(),
                    body: self.bodies.get(&code).copied(),
                    is_variant: variant.is_some(),
                }
            })
    }
}
