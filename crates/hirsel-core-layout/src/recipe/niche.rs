use super::*;

/// The niche with the most spare values among `fields` at `offsets` (ties to the
/// lowest offset).
pub(super) fn best_niche<'r>(
    physical: PhysicalLayout,
    shapes: &[Row],
    fields: &[Field],
    offsets: &[u64],
    get: &dyn Fn(TypeRef) -> &'r Recipe,
) -> Option<(usize, Niche)> {
    let mut best: Option<(usize, Niche)> = None;
    for (i, (f, &at)) in fields.iter().zip(offsets).enumerate() {
        if let Some(n) = field_niche(physical, shapes, &f.ty, get) {
            let n = Niche {
                offset: at + n.offset,
                ..n
            };
            let better = match best {
                None => true,
                Some((_, b)) => n.count > b.count || (n.count == b.count && n.offset < b.offset),
            };
            if better {
                best = Some((i, n));
            }
        }
    }
    best
}

/// The spare values of a fixed-layout field of type `ty`, from the field's start: the
/// one table of them (MEM-13 keeps it private).
///
/// - `Box`, `Rc`, `Arc` and a region reference: a null pointer.
/// - `List`, `String`, `Bytes` and `Map`: a capacity of 2^63 to 2^64 - 2. Storage of
///   2^63 elements never fits the address space, and a zero-sized element's list
///   holds 2^64 - 1 (SEM-4), so no carrier holds one. (The data pointer is no niche:
///   an empty string's may be null.)
/// - `bool`: 2 to 255. `char`: 0x110000 to 2^32 - 1.
/// - An inline value: its type's ([`Fixed::niche`]); an inline array: its first
///   element's.
///
/// Nothing else has one: integers and floats use every pattern, and a handle, a
/// code pointer or a resource pointer is not promised to be non-null here.
pub fn field_niche<'r>(
    physical: PhysicalLayout,
    shapes: &[Row],
    ty: &FieldTy,
    get: &dyn Fn(TypeRef) -> &'r Recipe,
) -> Option<Niche> {
    let n = |offset, width, start, count| {
        Some(Niche {
            offset,
            width,
            start,
            count,
        })
    };
    match ty {
        FieldTy::Box(_) | FieldTy::Rc(_) | FieldTy::Arc(_) | FieldTy::Shared(_) => {
            n(0, physical.pointer_bytes(), 0, 1)
        }
        FieldTy::RegionRef(t) if !matches!(shapes[t.index()].repr, Repr::Compact(_)) => {
            n(0, physical.pointer_bytes(), 0, 1)
        }
        FieldTy::Seq(_) | FieldTy::Columns(_) | FieldTy::Map(..) | FieldTy::FrozenBytes => {
            n(16, 8, 1 << 63, (1 << 63) - 1)
        }
        FieldTy::Scalar(crate::shape::Scalar::Bool) => n(0, 1, 2, 254),
        FieldTy::Scalar(crate::shape::Scalar::Char) => n(0, 4, 0x11_0000, (1 << 32) - 0x11_0000),
        FieldTy::Inline(t) => match (shapes[t.index()].repr, &get(*t).layout) {
            (Repr::Resource | Repr::Compact(_), _) => None,
            (_, Layout::Fixed(l)) => l.niche,
            (_, Layout::Compact(_)) => None,
        },
        FieldTy::Array(e, count) if *count > 0 => field_niche(physical, shapes, e, get),
        _ => None,
    }
}

/// A variant laid out as its dataful case's payload: offsets per case, end, and the
/// tag and the variant's own remaining niche. With one case with data, every other
/// case's fields must be zero-sized and without cleanup; with several,
/// [`several_dataful`] decides. `None` when the payload has too few spare values for
/// the other cases.
#[allow(clippy::type_complexity)]
pub(super) fn niche_layout(
    shapes: &[Row],
    rows: &[&[Field]],
    measured: &[Vec<(u64, u64, u64)>],
    shape: &Shape,
    out: &Computed<'_>,
) -> Result<Option<(Vec<Vec<u64>>, u64, Tag, Option<Niche>)>, LayoutError> {
    let get = |t: TypeRef| done(out, t);
    let dataful: Vec<usize> = (0..rows.len())
        .filter(|&r| measured[r].iter().any(|&(size, _, _)| size > 0))
        .collect();
    let &[d] = dataful.as_slice() else {
        return several_dataful(shapes, rows, measured, shape, out, &dataful);
    };
    if rows.len() < 2
        || rows
            .iter()
            .enumerate()
            .any(|(r, row)| r != d && row.iter().any(|f| needs_drop(shapes, &f.ty, out)))
    {
        return Ok(None);
    }
    let (row, end) = place_row(shape, rows[d], &measured[d], 0)?;
    let Some((_, niche)) = best_niche(out.physical, shapes, rows[d], &row, &get) else {
        return Ok(None);
    };
    let first = if d == 0 { 1 } else { 0 };
    let last = if d == rows.len() - 1 {
        rows.len() - 2
    } else {
        rows.len() - 1
    };
    let used = (last - first + 1) as u64;
    if niche.count < used {
        return Ok(None);
    }
    let offsets = (0..rows.len())
        .map(|r| {
            if r == d {
                row.clone()
            } else {
                vec![0; rows[r].len()]
            }
        })
        .collect();
    let tag = Tag {
        offset: niche.offset,
        width: niche.width,
        encoding: Encoding::Niche {
            dataful: d as u32,
            first: first as u32,
            last: last as u32,
            start: niche.start,
        },
    };
    let rest = (niche.count > used).then(|| Niche {
        start: niche.start.wrapping_add(used),
        count: niche.count - used,
        ..niche
    });
    Ok(Some((offsets, end, tag, rest)))
}

/// Lay out the largest case around its best niche. Each other case must fit
/// wholly before or after the niche word. Try the normal order first, then the
/// niche carrier first and last. Prefer the smallest enclosing size and keep
/// the first candidate on a tie. A niche must beat the direct tag on size.
#[allow(clippy::type_complexity)]
fn several_dataful(
    shapes: &[Row],
    rows: &[&[Field]],
    measured: &[Vec<(u64, u64, u64)>],
    shape: &Shape,
    out: &Computed<'_>,
    dataful: &[usize],
) -> Result<Option<(Vec<Vec<u64>>, u64, Tag, Option<Niche>)>, LayoutError> {
    if dataful.len() < 2 {
        return Ok(None);
    }
    let get = |t: TypeRef| done(out, t);
    let align = measured
        .iter()
        .flatten()
        .map(|&(_, a, _)| a)
        .max()
        .unwrap_or(1);
    let width = tag_width(rows.len());
    let tagged_align = align.max(width);
    let start = align_up(width, tagged_align);
    let orders: Vec<_> = measured
        .iter()
        .map(|m| field_order(shape.repr, m))
        .collect();
    let mut largest: Option<(usize, Vec<u64>, u64)> = None;
    for &r in dataful {
        let Ok((offsets, end)) = place_in_order(&measured[r], &orders[r], 0) else {
            return Ok(None);
        };
        if largest.as_ref().is_none_or(|(_, _, e)| end > *e) {
            largest = Some((r, offsets, end));
        }
    }
    let (d, ordinary, end) = largest.unwrap();
    // The tagged payload starts at an aligned offset for every field.
    let tagged = start
        .checked_add(end)
        .and_then(|end| checked_align_up(end, tagged_align));
    let order = &orders[d];
    let Some((carrier, niche)) = best_niche(out.physical, shapes, rows[d], &ordinary, &get) else {
        return Ok(None);
    };
    let relative = niche.offset - ordinary[carrier];
    let others: Vec<usize> = order.iter().copied().filter(|&i| i != carrier).collect();
    let niche_last: Vec<usize> = others.iter().copied().chain([carrier]).collect();
    let niche_first: Vec<usize> = [carrier]
        .into_iter()
        .chain(others.iter().copied())
        .collect();
    let first = if d == 0 { 1 } else { 0 };
    let last = if d == rows.len() - 1 {
        rows.len() - 2
    } else {
        rows.len() - 1
    };
    let used = (last - first + 1) as u64;
    let mut best: Option<(u64, Vec<Vec<u64>>, u64, Niche)> = None;
    let candidates = if shape.repr == Repr::Own {
        [order.as_slice(), &niche_first, &niche_last]
    } else {
        [order.as_slice(), &niche_last, &niche_first]
    };
    'order: for order in candidates {
        let Ok((row, end)) = place_in_order(&measured[d], order, 0) else {
            continue;
        };
        let niche = if shape.repr == Repr::Own {
            Niche {
                offset: row[carrier] + relative,
                ..niche
            }
        } else {
            best_niche(out.physical, shapes, rows[d], &row, &get)
                .unwrap()
                .1
        };
        if niche.count < used {
            continue;
        }
        let Some(size) = checked_align_up(end, align) else {
            continue;
        };
        let mut offsets = Vec::with_capacity(rows.len());
        for (r, m) in measured.iter().enumerate() {
            if r == d {
                offsets.push(row.clone());
                continue;
            }
            let Ok((before, before_end)) = place_in_order(m, &orders[r], 0) else {
                continue 'order;
            };
            if before_end <= niche.offset {
                offsets.push(before);
                continue;
            }
            let Ok((after, after_end)) = place_in_order(m, &orders[r], niche.offset + niche.width)
            else {
                continue 'order;
            };
            if after_end > size {
                continue 'order;
            }
            offsets.push(after);
        }
        if tagged.is_none_or(|tagged| size < tagged)
            && best.as_ref().is_none_or(|(s, ..)| size < *s)
        {
            best = Some((size, offsets, end, niche));
        }
    }
    let Some((_, offsets, end, niche)) = best else {
        return Ok(None);
    };
    let tag = Tag {
        offset: niche.offset,
        width: niche.width,
        encoding: Encoding::Niche {
            dataful: d as u32,
            first: first as u32,
            last: last as u32,
            start: niche.start,
        },
    };
    let rest = (niche.count > used).then(|| Niche {
        start: niche.start.wrapping_add(used),
        count: niche.count - used,
        ..niche
    });
    Ok(Some((offsets, end, tag, rest)))
}
