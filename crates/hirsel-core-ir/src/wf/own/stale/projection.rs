use super::*;

pub(super) fn address<'a>(l: &'a Names, extra: &'a [Vec<Pl>], a: usize) -> &'a [Pl] {
    if a < l.addrs.len() {
        &l.addrs[a]
    } else {
        &extra[a - l.addrs.len()]
    }
}

pub(super) fn intern(
    l: &Names,
    extra: &mut Vec<Vec<Pl>>,
    to: Option<usize>,
    mut places: Vec<Pl>,
    scratch: &Debit<'_>,
) -> Result<usize, Error> {
    places.sort_unstable();
    places.dedup();
    if let Some(to) = to
        && places == l.addrs[to]
    {
        return Ok(to);
    }
    if let Some(i) = extra.iter().position(|p| *p == places) {
        return Ok(l.addrs.len() + i);
    }
    scratch.reserve(extra, 1)?;
    extra.push(places);
    Ok(l.addrs.len() + extra.len() - 1)
}

pub(super) fn fields(
    l: &Names,
    extra: &mut Vec<Vec<Pl>>,
    to: usize,
    fields: &[u32],
    scratch: &Debit<'_>,
) -> Result<usize, Error> {
    if fields.is_empty() {
        return Ok(to);
    }
    let mut steps = Vec::new();
    scratch.reserve(&mut steps, fields.len())?;
    steps.extend(fields.iter().map(|&f| (0, f, 0)));
    let mut places = Vec::new();
    for p in &l.addrs[to] {
        scratch.reserve(&mut places, 1)?;
        places.push(extend(p, &steps, false));
    }
    intern(l, extra, Some(to), places, scratch)
}

pub(super) fn region_payload(
    m: &Module,
    result: TypeId,
    scratch: &Debit<'_>,
) -> Result<Option<(u8, u32, u32)>, Error> {
    use hirsel_core_layout::{Body::Variant, Repr};
    let row = &m.types[result.index()];
    let Variant(cases) = &row.body else {
        return Ok(None);
    };
    if !matches!(row.repr, Repr::Own | Repr::Scoped) {
        return Ok(None);
    };
    let mut payload = None;
    for (case, row) in cases.iter().enumerate() {
        for (field, entry) in row.fields.iter().enumerate() {
            if !region_free(m, &entry.ty, 0, scratch)? {
                if payload.is_some() {
                    return Ok(None);
                }
                payload = Some((1, case as u32, field as u32));
            }
        }
    }
    Ok(payload)
}

/// Whether a field's storage can never reach region data. Region data is only
/// region-kind values (MEM-2); an owned block (`Box`, `Seq`, `Columns`, `Map`)
/// is never region storage, so it reaches a region only through its elements.
fn region_free(
    m: &Module,
    field: &hirsel_core_layout::FieldTy,
    depth: usize,
    scratch: &Debit<'_>,
) -> Result<bool, Error> {
    use hirsel_core_layout::{Body as RowBody, Field, FieldTy, Repr};
    scratch.check()?;
    if depth > DEEP {
        return Ok(false);
    }
    let fields_are_free = |fields: &[Field]| {
        for field in fields {
            if !region_free(m, &field.ty, depth + 1, scratch)? {
                return Ok(false);
            }
        }
        Ok(true)
    };
    let row_is_free = |t: &hirsel_core_layout::TypeRef| {
        let row = &m.types[t.index()];
        if !matches!(row.repr, Repr::Own | Repr::Scoped) {
            return Ok(false);
        }
        match &row.body {
            RowBody::Record(fields) => fields_are_free(fields),
            RowBody::Variant(cases) => {
                for case in cases {
                    if !fields_are_free(&case.fields)? {
                        return Ok(false);
                    }
                }
                Ok(true)
            }
        }
    };
    match field {
        FieldTy::Scalar(_) | FieldTy::Vector(_) => Ok(true),
        FieldTy::Array(elem, _) | FieldTy::Seq(elem) | FieldTy::Columns(elem) => {
            region_free(m, elem, depth + 1, scratch)
        }
        FieldTy::Map(key, value) => {
            Ok(region_free(m, key, depth + 1, scratch)?
                && region_free(m, value, depth + 1, scratch)?)
        }
        FieldTy::Inline(t) | FieldTy::Box(t) => row_is_free(t),
        _ => Ok(false),
    }
}

pub(super) fn copied(
    l: &Names,
    extra: &mut Vec<Vec<Pl>>,
    to: usize,
    from: usize,
    held: usize,
    slots: Option<usize>,
    scratch: &Debit<'_>,
) -> Result<Option<usize>, Error> {
    let mut places = Vec::new();
    fn expanded<'a>(
        l: &Names,
        ps: &'a [Pl],
        slots: Option<usize>,
        scratch: &Debit<'_>,
    ) -> Result<std::borrow::Cow<'a, [Pl]>, Error> {
        match slots {
            Some(slots) => own_names::traced(l, slots, ps, scratch),
            None => Ok(std::borrow::Cow::Borrowed(ps)),
        }
    }
    let sources = expanded(l, &l.addrs[from], slots, scratch)?;
    let holds = expanded(l, address(l, extra, held), slots, scratch)?;
    for f in sources.iter() {
        for h in holds.iter() {
            if f.root != h.root || !overlap(f, h) {
                continue;
            }
            let depth = f.steps.len().min(h.steps.len());
            if f.steps[depth..].iter().any(|&(k, ..)| matches!(k, 6 | 7)) {
                continue;
            }
            let tail = if !f.cut && h.steps.starts_with(&f.steps) {
                &h.steps[depth..]
            } else {
                &[]
            };
            for t in &l.addrs[to] {
                scratch.reserve(&mut places, 1)?;
                places.push(extend(t, tail, false));
            }
        }
    }
    if places.is_empty() {
        return Ok(None);
    }
    intern(l, extra, Some(to), places, scratch).map(Some)
}

pub(super) fn carriers(
    m: &Module,
    at: &crate::wf::places::At,
    writable_only: bool,
    scratch: &Debit<'_>,
) -> Result<Vec<Vec<(u8, u32, u32)>>, Error> {
    use crate::wf::places::At;
    use hirsel_core_layout::{Body as RowBody, FieldTy as F};
    let mut work = Vec::new();
    let mut out = Vec::new();
    work.push((at.clone(), Vec::<(u8, u32, u32)>::new()));
    while let Some((at, path)) = work.pop() {
        scratch.check()?;
        match at {
            At::Declared(t) => {
                let mut field = |f: &F, step| -> Result<(), Error> {
                    if writable_only && matches!(f, F::View(_)) {
                        return Ok(());
                    }
                    let mut next = path.clone();
                    scratch.reserve(&mut next, 1)?;
                    next.push(step);
                    scratch.reserve(&mut work, 1)?;
                    work.push((crate::wf::places::field_at(m, f), next));
                    Ok(())
                };
                match &m.types[t.index()].body {
                    RowBody::Record(fs) => {
                        for (i, f) in fs.iter().enumerate() {
                            field(&f.ty, (0, i as u32, 0))?;
                        }
                    }
                    RowBody::Variant(cs) => {
                        for (c, case) in cs.iter().enumerate() {
                            for (i, f) in case.fields.iter().enumerate() {
                                field(&f.ty, (1, c as u32, i as u32))?;
                            }
                        }
                    }
                }
            }
            At::Array(elem, n) if n != 0 => {
                if (!writable_only || !matches!(elem, F::View(_)))
                    && has_carrier(
                        m,
                        crate::wf::places::field_at(m, &elem),
                        writable_only,
                        scratch,
                    )?
                {
                    scratch.reserve(&mut out, 1)?;
                    out.push(path);
                }
            }
            At::Field(F::Seq(_) | F::Columns(_) | F::Map(..)) => {
                scratch.reserve(&mut out, 1)?;
                out.push(path);
            }
            _ => {}
        }
    }
    Ok(out)
}

fn has_carrier(
    m: &Module,
    start: crate::wf::places::At,
    writable_only: bool,
    scratch: &Debit<'_>,
) -> Result<bool, Error> {
    use crate::wf::places::At;
    use hirsel_core_layout::{Body as RowBody, FieldTy as F};
    let mut work = vec![start];
    while let Some(at) = work.pop() {
        scratch.check()?;
        match at {
            At::Declared(t) => {
                let mut push_field = |f: &F| -> Result<(), Error> {
                    if writable_only && matches!(f, F::View(_)) {
                        return Ok(());
                    }
                    scratch.reserve(&mut work, 1)?;
                    work.push(crate::wf::places::field_at(m, f));
                    Ok(())
                };
                match &m.types[t.index()].body {
                    RowBody::Record(fs) => {
                        for f in fs {
                            push_field(&f.ty)?;
                        }
                    }
                    RowBody::Variant(cs) => {
                        for case in cs {
                            for f in &case.fields {
                                push_field(&f.ty)?;
                            }
                        }
                    }
                }
            }
            At::Array(elem, n) if n != 0 => {
                if !writable_only || !matches!(elem, F::View(_)) {
                    scratch.reserve(&mut work, 1)?;
                    work.push(crate::wf::places::field_at(m, &elem));
                }
            }
            At::Field(F::Seq(_) | F::Columns(_) | F::Map(..)) => return Ok(true),
            _ => {}
        }
    }
    Ok(false)
}

pub(super) fn part(
    l: &Names,
    extra: &mut Vec<Vec<Pl>>,
    a: usize,
    path: &[(u8, u32, u32)],
    scratch: &Debit<'_>,
) -> Result<usize, Error> {
    if path.is_empty() {
        return Ok(a);
    }
    let mut places = Vec::new();
    for p in &l.addrs[a] {
        scratch.reserve(&mut places, 1)?;
        places.push(extend(p, path, false));
    }
    intern(l, extra, Some(a), places, scratch)
}
