use super::{Target, Work};
use crate::ContentHash;
use hirsel_core_ir::FuncId;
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

impl Work<'_, '_> {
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
