use super::*;

pub(super) fn inst(c: &mut Ctx, inst: &Inst) -> R {
    match *inst {
        Inst::SeqPush { carrier, from } => {
            element(c, carrier, from)?;
            c.drops(from)
        }
        Inst::SeqPop { carrier, to } => {
            element(c, carrier, to)?;
            c.writes(to)
        }
        Inst::SeqTruncate {
            carrier,
            to,
            ty,
            fail,
        } => {
            let e = sequence(c, carrier)?;
            c.tid(ty)?;
            need(places::agrees(c.m, &e, PlaceTy::Declared(ty)), || {
                format!(
                    "a{}: seq.truncate cleans its elements as t{}, not their row",
                    carrier.0, ty.0
                )
            })?;
            c.is(to, Ty::Scalar(Scalar::U64))?;
            c.fail(fail, true)
        }
        Inst::Exchange { a, b } => {
            c.writes(a)?;
            c.writes(b)?;
            let (ta, tb) = (c.place(a)?, c.place(b)?);
            need(ta == tb, || {
                format!("exchange of places of two types (a{} and a{})", a.0, b.0)
            })?;
            if let PlaceTy::Declared(t) = ta {
                need(
                    matches!(
                        c.recipes[t.index()].layout,
                        hirsel_core_layout::Layout::Fixed(_)
                    ),
                    || "exchange requires fixed-size places".into(),
                )?;
            }
            Ok(())
        }
        _ => unreachable!("not a closed instruction"),
    }
}

fn sequence(c: &Ctx, carrier: AddressId) -> Result<places::At, String> {
    c.writes(carrier)?;
    let place = c.place(carrier)?;
    let e = match closed_edge(&c.m.types, place) {
        Some(hirsel_core_layout::FieldTy::Map(k, v)) => {
            Some(places::At::MapEntry((**k).clone(), (**v).clone()))
        }
        Some(hirsel_core_layout::FieldTy::Seq(e) | hirsel_core_layout::FieldTy::Columns(e)) => {
            Some(places::field_at(c.m, e))
        }
        _ => None,
    };
    e.ok_or_else(|| {
        format!(
            "a{}: a closed instruction on a place that is not a sequence, columns or map carrier",
            carrier.0
        )
    })
}

fn element(c: &Ctx, carrier: AddressId, element: AddressId) -> R {
    let e = sequence(c, carrier)?;
    let place = c.place(element)?;
    let at = places::unwrap(c.m, c.ats[element.index()].at.clone());
    let ok = match e {
        places::At::MapEntry(..) => places::agrees(c.m, &e, place),
        e => at == places::unwrap(c.m, e),
    };
    need(ok, || {
        format!(
            "a{}: not a place of a{}'s element type",
            element.0, carrier.0
        )
    })
}
