use super::*;

pub fn compact_extent(
    recipes: &[RecipeRow],
    ty: TypeRef,
    w: Width,
    base: u64,
    read_w: &dyn Fn(u64) -> u64,
    read_tag: &dyn Fn(u64, u64) -> u64,
) -> u64 {
    let Layout::Compact(set) = &recipes[ty.index()].layout else {
        panic!("compact_extent of a fixed layout")
    };
    let c = set.at(w);
    if let Some(e) = c.fixed_extent {
        return e;
    }
    let case = c
        .tag
        .map_or(0, |t| case_of(&t, read_tag(base + t.offset, t.width))) as usize;
    let row = &c.fields[case];
    let ends = field_ends(recipes, c, row, base, read_w, read_tag);
    ends.last()
        .copied()
        .unwrap_or(base + c.tag.map_or(0, |t| t.width))
        - base
}

pub fn compact_starts(
    recipes: &[RecipeRow],
    c: &Compact,
    row: &[CField],
    base: u64,
    read_w: &dyn Fn(u64) -> u64,
    read_tag: &dyn Fn(u64, u64) -> u64,
) -> Vec<u64> {
    let ends = field_ends(recipes, c, row, base, read_w, read_tag);
    row.iter()
        .map(|f| match f.pos {
            Pos::At(o) => base + o,
            Pos::After { field, plus } => ends[field as usize] + plus,
        })
        .collect()
}

fn field_ends(
    recipes: &[RecipeRow],
    c: &Compact,
    row: &[CField],
    base: u64,
    read_w: &dyn Fn(u64) -> u64,
    read_tag: &dyn Fn(u64, u64) -> u64,
) -> Vec<u64> {
    let w = c.width.bytes();
    let mut ends: Vec<u64> = Vec::with_capacity(row.len());
    for f in row {
        let start = match f.pos {
            Pos::At(o) => base + o,
            Pos::After { field, plus } => ends[field as usize] + plus,
        };
        let len = match &f.size {
            Size::Fixed(n) => *n,
            Size::FixedSpan { stride } => w + read_w(start) * stride,
            Size::SeqSpan => 2 * w + read_w(start + w),
            Size::IndexedSpan => 2 * w + read_w(start) * w + read_w(start + w),
            Size::Inline(t) => compact_extent(recipes, *t, c.width, start, read_w, read_tag),
        };
        ends.push(start + len);
    }
    ends
}

pub(super) fn packed_plain(shapes: &[Row], t: TypeRef) -> Result<Option<u64>, ()> {
    let shape = &shapes[t.index()];
    let Body::Record(fields) = &shape.body else {
        return Ok(None);
    };
    if shape.repr != Repr::Own || fields.is_empty() {
        return Ok(None);
    }
    let mut size = 0u64;
    for field in fields {
        let bytes = match &field.ty {
            FieldTy::Scalar(x) => Some(x.size()),
            FieldTy::Inline(t) => packed_plain(shapes, *t)?,
            _ => None,
        };
        let Some(bytes) = bytes else {
            return Ok(None);
        };
        size = size.checked_add(bytes).ok_or(())?;
    }
    Ok(Some(size))
}
