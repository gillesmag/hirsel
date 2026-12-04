use super::*;

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct GenericCall {
    pub operation: Option<CallOperation>,
    pub dictionaries: Vec<NameRecipe>,
}
/// A generic body's call whose callee is chosen by its instance's type arguments.
#[derive(Clone, Copy, Debug, serde::Serialize, serde::Deserialize)]
pub enum CallOperation {
    /// Key glue `op` at the row: derived where it is materialised, or inline.
    Key(key_glue::KeyOp, TypeId),
    /// `std.codec.of[T]()` at T's row: the call is of T's codec maker ([`codec_maker`]).
    CodecOf(TypeId),
    KeyCodecOf(TypeId),
    /// `list.sort_ordered` selects a core source body at the element type.
    OrderedSort,
}

pub(in crate::body) const ORDERED_SORT_COMPARISON: &str = "list.sort_ordered_comparison";
pub(in crate::body) const ORDERED_SORT_INTEGER: &str = "list.sort_ordered_integer";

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
    /// The concrete type must select the same radix body in checking and lowering.
    pub(in crate::body) fn ordered_sort_integer_type(&mut self, ty: TyId) -> Option<bool> {
        if has_param(&self.t, ty) {
            return Some(false);
        }
        let row = self.e.type_row(self.p, &mut self.t, ty)?;
        Some(ordered_sort_integer(&self.e.module, row))
    }
}

pub(super) fn sort_ordered(module: &Module, key: &mut InstanceKey) {
    let ty = key.arguments[0];
    if ordered_sort_integer(module, ty) {
        key.definition = DefPath::core(ORDERED_SORT_INTEGER);
        key.dictionaries = vec![format!("integer[{}]", module.types[ty.index()].name)];
    }
}
