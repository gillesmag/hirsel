use super::*;

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct GenericCall {
    pub operation: Option<CallOperation>,
    pub dictionaries: Vec<NameRecipe>,
}
#[derive(Clone, Copy, Debug, serde::Serialize, serde::Deserialize)]
pub enum CallOperation {
    Key(key_glue::KeyOp, TypeId),
    CodecOf(TypeId),
    KeyCodecOf(TypeId),
    OrderedSort,
    StableSort,
}

pub(in crate::body) const ORDERED_SORT_COMPARISON: &str = "list.sort_ordered_comparison";
pub(in crate::body) const ORDERED_SORT_INTEGER: &str = "list.sort_ordered_integer";
pub(in crate::body) const STABLE_SORT_OWNING: &str = "list.sort_stable_owning";

fn ordered_sort_integer(module: &Module, ty: TypeId) -> bool {
    matches!(
        key_glue::scalar_row(module, ty),
        Some(
            Scalar::U8
                | Scalar::U16
                | Scalar::U32
                | Scalar::U64
                | Scalar::I8
                | Scalar::I16
                | Scalar::I32
                | Scalar::I64
        )
    )
}

impl Cx<'_, '_, '_> {
    pub(in crate::body) fn ordered_sort_integer_type(&mut self, ty: TyId) -> Option<bool> {
        if has_param(&self.t, ty) {
            return Some(false);
        }
        let row = self.e.type_row(self.p, &mut self.t, ty)?;
        Some(ordered_sort_integer(&self.e.module, row))
    }
}

impl Cx<'_, '_, '_> {
    pub(in crate::body) fn element_cleans(&mut self, ty: TyId) -> Option<bool> {
        if has_param(&self.t, ty) {
            return Some(false);
        }
        let mark = self.e.module.types.len();
        let row = self.e.type_row(self.p, &mut self.t, ty)?;
        Some(self.e.recipe(self.p, row, mark)?.drop.is_some())
    }
}

pub(super) fn sort(op: CallOperation, module: &Module, key: &mut InstanceKey) {
    match op {
        CallOperation::OrderedSort => sort_ordered(module, key),
        CallOperation::StableSort => sort_stable(module, key),
        CallOperation::Key(..) | CallOperation::CodecOf(_) | CallOperation::KeyCodecOf(_) => {}
    }
}

fn sort_ordered(module: &Module, key: &mut InstanceKey) {
    let ty = key.arguments[0];
    if ordered_sort_integer(module, ty) {
        key.definition = DefPath::core(ORDERED_SORT_INTEGER);
        key.dictionaries = vec![format!("integer[{}]", module.types[ty.index()].name)];
    }
}

fn sort_stable(module: &Module, key: &mut InstanceKey) {
    let Ok(recipes) = hirsel_core_layout::compute(&module.types) else {
        return;
    };
    if recipes[key.arguments[0].index()].drop.is_some() {
        key.definition = DefPath::core(STABLE_SORT_OWNING);
    }
}
