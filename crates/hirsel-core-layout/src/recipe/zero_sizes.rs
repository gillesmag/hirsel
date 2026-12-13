use super::*;
use std::collections::HashMap;

#[derive(Default)]
pub(super) struct ZeroSizes(HashMap<TypeRef, bool>);

impl ZeroSizes {
    pub(super) fn field(&mut self, shapes: &[Row], ty: &FieldTy) -> bool {
        match ty {
            FieldTy::Inline(t) => {
                if let Some(&zero) = self.0.get(t) {
                    return zero;
                }
                // An inline cycle does not prove zero size.
                self.0.insert(*t, false);
                let shape = &shapes[t.index()];
                let zero = !matches!(shape.repr, Repr::Resource | Repr::Compact(_))
                    && matches!(&shape.body, Body::Record(fields)
                        if fields.iter().all(|f| self.field(shapes, &f.ty)));
                self.0.insert(*t, zero);
                zero
            }
            FieldTy::Array(e, n) => *n == 0 || self.field(shapes, e),
            _ => false,
        }
    }
}

impl ZeroSizes {
    pub(super) fn truncate(&mut self, len: usize) {
        self.0.retain(|row, _| row.index() < len);
    }
}
