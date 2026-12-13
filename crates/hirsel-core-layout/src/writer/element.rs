use super::{clone, extent};
use crate::{FieldTy, RecipeRow, Row, TypeRef};

pub fn table(
    rows: &[Row],
    recipes: &[RecipeRow],
    input: TypeRef,
    output: TypeRef,
) -> Option<Vec<u8>> {
    let source = clone::locator_target(rows, input)?;
    let (element, indexed) = match source {
        FieldTy::SeqSpan(e) => (e.as_ref(), false),
        FieldTy::IndexedSpan(e) => (e.as_ref(), true),
        _ => return None,
    };
    if clone::locator_target(rows, output)? != element {
        return None;
    }
    let linked = clone::clone_table(rows, recipes, output)? == u64::MAX.to_le_bytes();
    let mut plan = vec![0; 8];
    plan[0] = u8::from(indexed);
    plan[1] = u8::from(linked);
    plan.extend(extent::table(recipes, element)?);
    Some(plan)
}

pub fn range<C, E>(
    context: &mut C,
    plan: &[u8],
    width: u64,
    at: u64,
    len: u64,
    index: u64,
    read: impl Fn(&C, u64, usize) -> u64,
    mut checkpoint: impl FnMut(&mut C) -> Result<(), E>,
) -> Result<Option<(u64, u64, u64)>, E> {
    let Some((flags, table)) = plan.split_at_checked(8) else {
        return Ok(None);
    };
    if !matches!(width, 2 | 4 | 8) || at > len || 2 * width > len - at {
        return Ok(None);
    }
    let count = read(context, at, width as usize);
    let bytes = read(context, at + width, width as usize);
    let first = at + 2 * width;
    if index >= count || bytes > len - first {
        return Ok(None);
    }
    let end = first + bytes;
    let mut start = first;
    let skip = |cx: &C, pos| extent::skip(table, width, pos, end, |at, n| read(cx, at, n));
    if flags[0] != 0 {
        if count > (len - end) / width {
            return Ok(None);
        }
        let off = read(context, end + index * width, width as usize);
        if off > bytes {
            return Ok(None);
        }
        start += off;
    } else {
        for _ in 0..index {
            checkpoint(context)?;
            let Some(next) = skip(context, start) else {
                return Ok(None);
            };
            start = next;
        }
    }
    Ok(skip(context, start).map(|next| {
        if flags[1] != 0 {
            (0, len, start)
        } else {
            (start, next - start, 0)
        }
    }))
}

pub fn seq_index_table(
    rows: &[Row],
    recipes: &[RecipeRow],
    input: TypeRef,
    output: TypeRef,
) -> Option<Vec<u8>> {
    let shape = rows.get(input.index())?;
    if !matches!(shape.repr, crate::Repr::Own | crate::Repr::Scoped) || shape.finalizer.is_some() {
        return None;
    }
    let [seq, offsets] = shape.fields(None)? else {
        return None;
    };
    let FieldTy::Locator(seq_target) = &seq.ty else {
        return None;
    };
    let FieldTy::SeqSpan(element) = seq_target.as_ref() else {
        return None;
    };
    let FieldTy::Locator(off_target) = &offsets.ty else {
        return None;
    };
    if !matches!(off_target.as_ref(), FieldTy::FixedSpan(e) if **e == FieldTy::Scalar(crate::Scalar::U64))
    {
        return None;
    }
    if clone::locator_target(rows, output)? != element.as_ref() {
        return None;
    }
    let linked = clone::clone_table(rows, recipes, output)? == u64::MAX.to_le_bytes();
    let mut plan = vec![0; 8];
    plan[1] = u8::from(linked);
    plan.extend(extent::table(recipes, element)?);
    Some(plan)
}

pub fn step_range(
    plan: &[u8],
    width: u64,
    at: u64,
    len: u64,
    cursor: u64,
    read: impl Fn(u64, usize) -> u64,
) -> Option<(u64, u64, u64, u64)> {
    let (flags, table) = plan.split_at_checked(8)?;
    if !matches!(width, 2 | 4 | 8) || at > len || 2 * width > len - at {
        return None;
    }
    let bytes = read(at + width, width as usize);
    let first = at + 2 * width;
    if bytes > len - first || cursor >= bytes {
        return None;
    }
    let end = first + bytes;
    let start = first + cursor;
    let next = extent::skip(table, width, start, end, read)?;
    let (delta, out_len, out_at) = if flags[1] != 0 {
        (0, len, start)
    } else {
        (start, next - start, 0)
    };
    Some((delta, out_len, out_at, next - first))
}

#[allow(clippy::too_many_arguments)]
pub fn seq_index_range(
    plan: &[u8],
    seq_width: u64,
    seq_at: u64,
    seq_len: u64,
    off_width: u64,
    off_at: u64,
    off_len: u64,
    index: u64,
    read_seq: impl Fn(u64, usize) -> u64,
    read_off: impl Fn(u64, usize) -> u64,
) -> Option<(u64, u64, u64)> {
    let (flags, table) = plan.split_at_checked(8)?;
    if !matches!(seq_width, 2 | 4 | 8)
        || !matches!(off_width, 2 | 4 | 8)
        || seq_at > seq_len
        || 2 * seq_width > seq_len - seq_at
        || off_at > off_len
        || off_width > off_len - off_at
    {
        return None;
    }
    let count = read_off(off_at, off_width as usize);
    if index >= count {
        return None;
    }
    let slot = off_at
        .checked_add(off_width)?
        .checked_add(index.checked_mul(8)?)?;
    if slot.checked_add(8)? > off_len {
        return None;
    }
    let off = read_off(slot, 8);
    let bytes = read_seq(seq_at + seq_width, seq_width as usize);
    let first = seq_at + 2 * seq_width;
    if bytes > seq_len - first || off >= bytes {
        return None;
    }
    let end = first + bytes;
    let start = first + off;
    let next = extent::skip(table, seq_width, start, end, read_seq)?;
    if flags[1] != 0 {
        Some((0, seq_len, start))
    } else {
        Some((start, next - start, 0))
    }
}
