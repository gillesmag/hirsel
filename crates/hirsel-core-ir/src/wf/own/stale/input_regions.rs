use super::*;
use hirsel_core_layout::{Body as RowBody, FieldTy, Repr, TypeRef};

use std::collections::HashSet;

fn field_of(place: PlaceTy) -> Option<FieldTy> {
    match place {
        PlaceTy::Declared(t) => Some(FieldTy::Inline(TypeRef(t.0))),
        PlaceTy::Value(Ty::Ptr(pt)) => Some(FieldTy::Ptr(pt)),
        _ => None,
    }
}

fn fields(m: &Module, field: FieldTy, root: usize, scratch: &Debit<'_>) -> Result<Vec<Pl>, Error> {
    let mut work = vec![(
        field,
        Pl {
            root,
            steps: vec![],
            cut: false,
        },
    )];
    let mut cut_fields = HashSet::new();
    let mut result = Vec::new();
    while let Some((field, path)) = work.pop() {
        scratch.check()?;
        if path.cut {
            scratch.allocation::<(FieldTy, Pl)>(1)?;
            if !cut_fields.insert((field.clone(), path.clone())) {
                continue;
            }
        }
        if matches!(
            field,
            FieldTy::Mut(_) | FieldTy::SealedBuilder(_) | FieldTy::Locator(_)
        ) || matches!(&field, FieldTy::View(f) if matches!(&**f, FieldTy::Inline(t) if matches!(m.types[t.index()].repr, Repr::Compact(_))))
            || matches!(field, FieldTy::Ptr(pt) if matches!(m.pointees[pt.index()], Pointee::Writer(_)))
        {
            scratch.reserve(&mut result, 1)?;
            result.push(path);
            continue;
        }
        let mut next = |step, field: FieldTy| -> Result<(), Error> {
            scratch.allocation::<(u8, u32, u32)>(path.steps.len() + 1)?;
            let target = extend(&path, &[step], false);
            scratch.reserve(&mut work, 1)?;
            work.push((field, target));
            Ok(())
        };
        match field {
            FieldTy::Inline(t)
                if matches!(
                    m.types[t.index()].repr,
                    Repr::Own | Repr::Scoped | Repr::Region
                ) =>
            {
                match &m.types[t.index()].body {
                    RowBody::Record(fs) => {
                        for (i, f) in fs.iter().enumerate() {
                            next((0, i as u32, 0), f.ty.clone())?;
                        }
                    }
                    RowBody::Variant(cs) => {
                        for (c, case) in cs.iter().enumerate() {
                            for (i, f) in case.fields.iter().enumerate() {
                                next((1, c as u32, i as u32), f.ty.clone())?;
                            }
                        }
                    }
                }
            }
            FieldTy::Array(f, n) if n != 0 => {
                scratch.reserve(&mut work, 1)?;
                work.push((*f, Pl { cut: true, ..path }));
            }
            FieldTy::View(f) => {
                scratch.reserve(&mut work, 1)?;
                work.push((*f, path));
            }
            FieldTy::Ptr(pt) | FieldTy::BorrowMut(pt) => {
                if let Pointee::Place(place) = m.pointees[pt.index()]
                    && let Some(field) = field_of(place)
                {
                    next((6, 0, 0), field)?;
                }
            }
            _ => {}
        }
    }
    Ok(result)
}

pub(super) fn initial(
    m: &Module,
    sig: &Signature,
    own: &Own<'_>,
    entry: &[ValueId],
    ctx: &mut Sources<'_>,
    carried: &mut Vec<bool>,
    scratch: &Debit<'_>,
) -> Result<usize, Error> {
    let skip = usize::from(sig.dest.is_some());
    for (j, p) in sig.params.iter().enumerate() {
        let place = match *p {
            Param::Borrow { pt, .. } | Param::Own(pt) => match m.pointees[pt.index()] {
                Pointee::Place(place) => Some(place),
                Pointee::Writer(_) => Some(PlaceTy::Value(Ty::Ptr(pt))),
                _ => None,
            },
            Param::Address { place, .. } => Some(place),
            _ => None,
        };
        let Some(field) = place.and_then(field_of) else {
            continue;
        };
        let root = own.slots + entry[j + skip].index();
        for place in fields(m, field, root, scratch)? {
            let id = projection::intern(
                ctx.l,
                &mut ctx.projected,
                None,
                vec![place.clone()],
                scratch,
            )?;
            let slot = Held::Input(j as u32);
            let witness = sig.anchors.iter().find(|k| {
                k.into == slot
                    && k.fields
                        .iter()
                        .zip(&place.steps)
                        .all(|(&f, &step)| step == (0, f, 0))
                    && k.fields.len() <= place.steps.len()
            });
            let witness = witness.and_then(|k| match k.from {
                KeptFrom::Region(t) => Some(entry[t as usize + skip]),
                _ => None,
            });
            let value = ctx.l.vals.len() + ctx.snapshots.len();
            scratch.reserve(&mut ctx.snapshots, 1)?;
            ctx.snapshots
                .push(region_tokens::Source::Input(j as u32, witness));
            scratch.reserve(&mut ctx.stores, 1)?;
            scratch.reserve(carried, 1)?;
            ctx.stores.push((id, value));
            carried.push(true);
        }
    }
    Ok(ctx.stores.len())
}

pub(super) fn invalid(
    ctx: &Sources<'_>,
    regions: &region_tokens::Origins,
    scratch: &Debit<'_>,
) -> Result<HashMap<usize, Vec<Id>>, Error> {
    let mut invalid = HashMap::<_, Vec<_>>::new();
    for &(index, a, witness) in &ctx.requirements {
        let mut reached = own_names::traced(ctx.l, ctx.slots, ctx.addr(a), scratch)?.into_owned();
        let mut cursor = 0;
        while cursor < reached.len() {
            let place = reached[cursor].clone();
            cursor += 1;
            for &(word, value) in &ctx.stores {
                scratch.check()?;
                let Some(values) = ctx.l.vals.get(value) else {
                    continue;
                };
                if regions.by_value.contains_key(&value)
                    || !ctx.addr(word).iter().any(|p| overlap(&place, p))
                {
                    continue;
                }
                for p in own_names::traced(ctx.l, ctx.slots, values, scratch)?.iter() {
                    if !reached.contains(p) {
                        scratch.reserve(&mut reached, 1)?;
                        reached.push(p.clone());
                    }
                }
            }
        }
        for (k, &(held, token)) in ctx.stores.iter().enumerate() {
            scratch.check()?;
            let Some(origins) = regions.by_value.get(&token) else {
                continue;
            };
            if witness == token
                || origins.len() == 1 && regions.by_value.get(&witness) == Some(origins)
            {
                continue;
            }
            if reached
                .iter()
                .any(|arg| ctx.addr(held).iter().any(|p| overlap(arg, p)))
            {
                let ids = invalid.entry(index).or_default();
                scratch.reserve(ids, 1)?;
                ids.push(Id::Armed(k as u32));
            }
        }
    }
    Ok(invalid)
}

impl Stale {
    pub(in crate::wf) fn bind_regions(&self, index: usize, now: &[u8]) -> Result<(), Refusal> {
        refuse(
            self.invalid_bindings
                .get(&index)
                .is_none_or(|bits| bits.iter().all(|&b| now[self.at + b as usize] == 0)),
            Kind::BorrowEscape,
            || "the argument holds storage from a different region witness".into(),
        )
    }
}
