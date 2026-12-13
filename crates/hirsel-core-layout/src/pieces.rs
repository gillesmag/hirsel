//! Naturally aligned copy pieces that skip private padding and avoid store-forwarding stalls.

use crate::{FieldTy, Layout, RecipeRow, Repr, Row, TypeRef, held_size};

/// Occupied bytes only when they form at most two aligned pieces with a hole; `None` keeps memcpy.
pub fn holed_pieces(shapes: &[Row], recipes: &[RecipeRow], t: TypeRef) -> Option<Vec<(u64, u64)>> {
    let mut ranges = Vec::new();
    occupied(shapes, recipes, t, 0, &mut ranges)?;
    let merged = merge(ranges, |start, end| start <= end);
    if merged == [(0, fixed_size(recipes, t)?)] {
        return None;
    }
    let pieces = split(&merged);
    (pieces.len() <= 2).then_some(pieces)
}

/// Per-leaf copy pieces for `take` parameters so loads stay within caller stores; `None` keeps memcpy.
pub fn leaf_pieces(shapes: &[Row], recipes: &[RecipeRow], t: TypeRef) -> Option<Vec<(u64, u64)>> {
    let mut ranges = Vec::new();
    occupied(shapes, recipes, t, 0, &mut ranges)?;
    let pieces = split(&merge(ranges, |start, end| start < end));
    (pieces.len() <= LEAF_PIECES && pieces.iter().any(|&(_, width)| width < 8)).then_some(pieces)
}

pub const LEAF_PIECES: usize = 8;

fn fixed_size(recipes: &[RecipeRow], t: TypeRef) -> Option<u64> {
    match &recipes[t.index()].layout {
        Layout::Fixed(f) => Some(f.size),
        Layout::Compact(_) => None,
    }
}

fn merge(mut ranges: Vec<(u64, u64)>, joins: impl Fn(u64, u64) -> bool) -> Vec<(u64, u64)> {
    ranges.sort_unstable();
    let mut merged: Vec<(u64, u64)> = Vec::new();
    for (start, end) in ranges {
        match merged.last_mut() {
            Some(last) if joins(start, last.1) => last.1 = last.1.max(end),
            _ => merged.push((start, end)),
        }
    }
    merged
}

fn split(ranges: &[(u64, u64)]) -> Vec<(u64, u64)> {
    let mut pieces = Vec::new();
    for &(start, end) in ranges {
        let mut at = start;
        while at < end {
            let width = [8, 4, 2, 1]
                .into_iter()
                .find(|w| at % w == 0 && at + w <= end)
                .expect("a one-byte piece fits");
            pieces.push((at, width));
            at += width;
        }
    }
    pieces
}

fn by_block(shapes: &[Row], t: TypeRef) -> bool {
    matches!(shapes[t.index()].repr, Repr::Resource | Repr::Region)
}

fn occupied(
    shapes: &[Row],
    recipes: &[RecipeRow],
    t: TypeRef,
    at: u64,
    out: &mut Vec<(u64, u64)>,
) -> Option<()> {
    let Layout::Fixed(f) = &recipes[t.index()].layout else {
        return None;
    };
    if by_block(shapes, t) {
        out.push((at, at + 8));
        return Some(());
    }
    if let Some(tag) = f.tag {
        out.push((at + tag.offset, at + tag.offset + tag.width));
    }
    let shape = &shapes[t.index()];
    for (case, offsets) in f.offsets.iter().enumerate() {
        let case = f.tag.map(|_| case as u32);
        for (field, &offset) in shape.fields(case)?.iter().zip(offsets) {
            occupied_field(shapes, recipes, shape.repr, &field.ty, at + offset, out)?;
        }
    }
    (out.len() <= 64).then_some(())
}

fn occupied_field(
    shapes: &[Row],
    recipes: &[RecipeRow],
    holder: Repr,
    ty: &FieldTy,
    at: u64,
    out: &mut Vec<(u64, u64)>,
) -> Option<()> {
    match ty {
        FieldTy::Inline(t) if matches!(recipes[t.index()].layout, Layout::Fixed(_)) => {
            occupied(shapes, recipes, *t, at, out)
        }
        FieldTy::Array(element, n) if *n <= 4 => {
            let stride = held_size(shapes, recipes, holder, element).0;
            (0..*n).try_for_each(|i| {
                occupied_field(shapes, recipes, holder, element, at + i * stride, out)
            })
        }
        _ => {
            let size = held_size(shapes, recipes, holder, ty).0;
            out.push((at, at + size));
            Some(())
        }
    }
}
