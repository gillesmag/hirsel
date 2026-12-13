use super::extent;
use crate::{Body, FieldTy, RecipeRow, Repr, Row, TypeRef};
use std::collections::HashSet;

pub fn locator_target(rows: &[Row], row: TypeRef) -> Option<&FieldTy> {
    let shape = rows.get(row.index())?;
    if !matches!(shape.repr, Repr::Own | Repr::Scoped) || shape.finalizer.is_some() {
        return None;
    }
    let [field] = shape.fields(None)? else {
        return None;
    };
    match &field.ty {
        FieldTy::Locator(target) => Some(target),
        f @ (FieldTy::Text
        | FieldTy::FixedSpan(_)
        | FieldTy::SeqSpan(_)
        | FieldTy::IndexedSpan(_)) => Some(f),
        _ => None,
    }
}

/// `u64::MAX` selects a whole-window copy; otherwise starts with the first width's extent index.
pub fn clone_table(rows: &[Row], recipes: &[RecipeRow], row: TypeRef) -> Option<Vec<u8>> {
    let target = locator_target(rows, row)?;
    let mut pending = vec![target];
    let mut seen = HashSet::new();
    while let Some(field) = pending.pop() {
        match field {
            FieldTy::Link(_) => return Some(u64::MAX.to_le_bytes().to_vec()),
            FieldTy::Inline(t) if seen.insert(*t) => match &rows.get(t.index())?.body {
                Body::Record(fs) => pending.extend(fs.iter().map(|f| &f.ty)),
                Body::Variant(cs) => {
                    pending.extend(cs.iter().flat_map(|c| c.fields.iter().map(|f| &f.ty)))
                }
            },
            FieldTy::SeqSpan(e)
            | FieldTy::IndexedSpan(e)
            | FieldTy::FixedSpan(e)
            | FieldTy::Array(e, _) => pending.push(e),
            FieldTy::Scalar(_) | FieldTy::Text | FieldTy::Inline(_) => {}
            _ => return None,
        }
    }
    extent::table(recipes, target)
}

pub fn range(
    table: &[u8],
    width: u64,
    at: u64,
    len: u64,
    read: impl Fn(u64, usize) -> u64,
) -> Option<(u64, u64, u64)> {
    if !matches!(width, 2 | 4 | 8) || at > len {
        return None;
    }
    if table == u64::MAX.to_le_bytes() {
        return Some((0, len, at));
    }
    let end = extent::skip(table, width, at, len, read)?;
    Some((at, end.checked_sub(at)?, 0))
}
