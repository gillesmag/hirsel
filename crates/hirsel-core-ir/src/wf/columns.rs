use super::{Debit, Error, Pointee, RefusalKind, refuse};
use hirsel_core_layout::{Body, FieldTy as F, Repr, Row};

pub(super) fn field_wf(
    shapes: &[Row],
    signatures: usize,
    pointees: &[Pointee],
    scoped: bool,
    field: &F,
    budget: &Debit<'_>,
) -> Result<(), Error> {
    if let F::Inline(t)
    | F::Box(t)
    | F::Rc(t)
    | F::Arc(t)
    | F::Shared(t)
    | F::RegionRef(t)
    | F::Link(t) = field
        && let Some(row) = shapes.get(t.index())
    {
        refuse(
            row.repr != Repr::Scoped || scoped && matches!(field, F::Inline(_)),
            RefusalKind::ScopedEscape,
            || format!("scoped row `{}` outside a frame", row.name),
        )
        .map_err(Error::Own)?;
    }
    match field {
        F::Inline(t)
        | F::Box(t)
        | F::Rc(t)
        | F::Arc(t)
        | F::Shared(t)
        | F::RegionRef(t)
        | F::Link(t)
            if t.index() >= shapes.len() =>
        {
            Err(Error::Invalid("unknown type".into()))
        }
        F::Fn(s)
        | F::OwnFn(s)
        | F::ScopedFn(s)
        | F::Code(s)
        | F::Descriptor(s)
        | F::CodeSlot(s)
            if s.index() >= signatures =>
        {
            Err(Error::Invalid("unknown signature".into()))
        }
        F::Ptr(p) | F::BorrowMut(p) => {
            let pt = pointees
                .get(p.index())
                .ok_or_else(|| Error::Invalid("unknown pointee".into()))?;
            if !scoped {
                return Err(Error::Invalid(
                    "ptr field is allowed only inside scoped rows".into(),
                ));
            }
            if matches!(pt, Pointee::Writer(_)) {
                return Err(Error::Invalid("a writer cannot be stored in a row".into()));
            }
            if pt.is_static() {
                return Err(Error::Invalid(
                    "static pointee is not allowed in a row field".into(),
                ));
            }
            Ok(())
        }
        F::Columns(row) => {
            if let Some(finalizer) = row_finalizer(shapes, row, &budget.scratch())? {
                Err(Error::Invalid(format!(
                    "columnar row or field `{finalizer}` has a finalizer"
                )))
            } else {
                field_wf(shapes, signatures, pointees, false, row, budget)
            }
        }
        F::Seq(e) => field_wf(shapes, signatures, pointees, false, e, budget),
        F::Array(e, _)
        | F::View(e)
        | F::Mut(e)
        | F::SealedBuilder(e)
        | F::Locator(e)
        | F::FixedSpan(e)
        | F::SeqSpan(e)
        | F::IndexedSpan(e) => field_wf(shapes, signatures, pointees, scoped, e, budget),
        F::Map(k, v) => {
            field_wf(shapes, signatures, pointees, false, k, budget)?;
            field_wf(shapes, signatures, pointees, false, v, budget)
        }
        _ => Ok(()),
    }
}

fn row_finalizer<'a>(
    shapes: &'a [Row],
    mut field: &'a F,
    budget: &Debit<'_>,
) -> Result<Option<&'a str>, Error> {
    let mut seen = Vec::new();
    let mut pending: Vec<&F> = Vec::new();
    loop {
        budget.poll()?;
        match field {
            F::Inline(t) | F::Box(t) | F::Rc(t) | F::Arc(t) | F::Shared(t) => {
                let shape = shapes
                    .get(t.index())
                    .ok_or_else(|| Error::Invalid("unknown type".into()))?;
                if seen.is_empty() {
                    budget.reserve(&mut seen, shapes.len())?;
                    seen.resize(shapes.len(), 0u8);
                }
                if seen[t.index()] == 0 {
                    if shape.finalizer.is_some() {
                        return Ok(Some(&shape.name));
                    }
                    seen[t.index()] = 1;
                    match &shape.body {
                        Body::Record(fields) => {
                            budget.reserve(&mut pending, fields.len())?;
                            pending.extend(fields.iter().map(|f| &f.ty));
                        }
                        Body::Variant(cases) => {
                            for case in cases {
                                budget.reserve(&mut pending, case.fields.len())?;
                                pending.extend(case.fields.iter().map(|f| &f.ty));
                            }
                        }
                    }
                }
            }
            F::Seq(e) | F::Columns(e) | F::Array(e, _) => {
                field = e;
                continue;
            }
            F::Map(k, v) => {
                budget.reserve(&mut pending, 1)?;
                pending.push(k);
                field = v;
                continue;
            }
            _ => {}
        }
        let Some(next) = pending.pop() else {
            return Ok(None);
        };
        field = next;
    }
}
