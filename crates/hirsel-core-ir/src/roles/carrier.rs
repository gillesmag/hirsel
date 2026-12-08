use crate::{Module, TypeId};
use hirsel_core_layout::{Body as Shaped, FieldTy, Repr};

/// A carrier type: an own record whose one field is a `seq` or `columns` of a plain
/// element (`String`, `Bytes`, `List` or `Columns` of scalars or of pointer-free own
/// records). Its buffer holds plain bytes only, never a carrier or a pointer.
pub fn carrier(m: &Module, t: TypeId) -> bool {
    let Some(shape) = m.types.get(t.index()) else {
        return false;
    };
    matches!(
        (&shape.repr, &shape.body),
        (Repr::Own, Shaped::Record(fields))
            if matches!(&fields[..], [f] if matches!(&f.ty, FieldTy::Seq(e) | FieldTy::Columns(e) if plain(m, e)))
    )
}

/// A field type whose bytes hold no pointer: scalars, inline arrays of plain
/// elements, and own records or variants of plain fields with no finalizer or
/// clone body.
fn plain(m: &Module, ty: &FieldTy) -> bool {
    match ty {
        FieldTy::Scalar(_) | FieldTy::Vector(_) => true,
        FieldTy::Array(e, _) => plain(m, e),
        FieldTy::Inline(r) => m.types.get(r.index()).is_some_and(|shape| {
            shape.repr == Repr::Own
                && shape.finalizer.is_none()
                && shape.clone.is_none()
                && match &shape.body {
                    Shaped::Record(fields) => fields.iter().all(|f| plain(m, &f.ty)),
                    Shaped::Variant(cases) => cases
                        .iter()
                        .all(|c| c.fields.iter().all(|f| plain(m, &f.ty))),
                }
        }),
        _ => false,
    }
}
