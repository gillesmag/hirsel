use super::origins::{Fills, coarsen, held, reaches_tagged};
use super::*;
use hirsel_core_layout::FieldTy;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Word {
    Mut,
    View,
}

fn word(m: &Module, f: &FieldTy) -> Option<(Word, bool)> {
    match f {
        FieldTy::Ptr(pt) | FieldTy::BorrowMut(pt) => matches!(
            m.pointees.get(pt.0 as usize),
            Some(Pointee::Place(_) | Pointee::Node(_) | Pointee::Storage(_) | Pointee::Writer(_))
        )
        .then_some((Word::Mut, true)),
        FieldTy::Dest | FieldTy::Writer | FieldTy::Mut(_) => Some((Word::Mut, true)),
        FieldTy::View(_) | FieldTy::ScopedFn(_) => Some((Word::View, true)),
        FieldTy::Box(_) | FieldTy::Seq(_) | FieldTy::Columns(_) | FieldTy::Map(..) => {
            Some((Word::Mut, false))
        }
        _ => None,
    }
}

pub(super) fn may_hold_mut_borrow(m: &Module, t: TypeId) -> bool {
    fn walk(m: &Module, t: TypeId, depth: usize) -> bool {
        if depth >= DEEP {
            return true;
        }
        let Some(row) = m.types.get(t.index()) else {
            return false;
        };
        if matches!(row.repr, hirsel_core_layout::Repr::Compact(_)) {
            return false;
        }
        let check_field = |f: &FieldTy| match word(m, f) {
            Some((Word::Mut, true)) => true,
            Some(_) => false,
            None => match f {
                FieldTy::Inline(r) => walk(m, TypeId(r.0), depth + 1),
                FieldTy::Array(inner, n) if *n != 0 => match &**inner {
                    FieldTy::Inline(r) => walk(m, TypeId(r.0), depth + 1),
                    other => matches!(word(m, other), Some((Word::Mut, true))),
                },
                _ => false,
            },
        };
        match &row.body {
            hirsel_core_layout::Body::Record(fs) => fs.iter().any(|f| check_field(&f.ty)),
            hirsel_core_layout::Body::Variant(cs) => cs
                .iter()
                .any(|c| c.fields.iter().any(|f| check_field(&f.ty))),
        }
    }
    walk(m, t, 0)
}

fn words(
    m: &Module,
    t: TypeId,
    at: &mut Steps,
    out: &mut Vec<(Steps, Word, bool)>,
    scratch: &Debit<'_>,
) -> Result<(), Error> {
    let Some(row) = m.types.get(t.index()) else {
        return Ok(());
    };
    if matches!(row.repr, hirsel_core_layout::Repr::Compact(_)) || at.len() >= DEEP {
        return Ok(());
    }
    let cases: Vec<(Option<u32>, &[hirsel_core_layout::Field])> = match &row.body {
        hirsel_core_layout::Body::Record(fs) => vec![(None, fs)],
        hirsel_core_layout::Body::Variant(cs) => cs
            .iter()
            .enumerate()
            .map(|(c, k)| (Some(c as u32), &k.fields[..]))
            .collect(),
    };
    scratch.allocation::<(Option<u32>, usize)>(cases.len())?;
    for (case, fields) in cases {
        for (f, field) in fields.iter().enumerate() {
            scratch.check()?;
            at.push(match case {
                None => (0, f as u32, 0),
                Some(c) => (1, c, f as u32),
            });
            if let Some((k, is_borrow)) = word(m, &field.ty) {
                scratch.reserve(out, 1)?;
                scratch.allocation::<(u8, u32, u32)>(at.len())?;
                out.push((at.clone(), k, is_borrow));
            } else if let FieldTy::Inline(r) = field.ty {
                words(m, TypeId(r.0), at, out, scratch)?;
            }
            at.pop();
        }
    }
    Ok(())
}

pub(super) fn check(
    m: &Module,
    b: &Body,
    n: &Names,
    origins: &[Vec<Pl>],
    fills: &Fills,
    scratch: &Debit<'_>,
) -> Result<(), Error> {
    let slots = b.slots.len();
    let entry = b.blocks.first().map_or(&[][..], |k| {
        k.params.get(&b.pools.values).unwrap_or_default()
    });
    let mut rows: Vec<(TypeId, Vec<(Steps, Word, bool)>)> = Vec::new();
    let mut leaves = |bi: usize, what: &dyn Fn() -> String, places: &[Pl], t: TypeId| {
        let at = match rows.iter().position(|(r, _)| *r == t) {
            Some(at) => at,
            None => {
                let mut ws = Vec::new();
                words(m, t, &mut Vec::new(), &mut ws, scratch)?;
                scratch.reserve(&mut rows, 1)?;
                rows.push((t, ws));
                rows.len() - 1
            }
        };
        let ws = &rows[at].1;
        if ws.len() < 2
            || !ws.iter().any(|(_, _, is_borrow)| *is_borrow)
            || !ws.iter().any(|(_, k, _)| *k == Word::Mut)
        {
            return Ok(());
        }
        let coarsen_tagged = |raw: Vec<(Pl, Option<usize>)>| -> Vec<(Pl, Option<usize>)> {
            let mut out = Vec::with_capacity(raw.len());
            for (mut q, put) in raw {
                coarsen(&mut q);
                if !out.iter().any(|(e, k)| *e == q && *k == put) {
                    out.push((q, put));
                }
            }
            out
        };
        for p in places {
            if p.cut || p.steps.len() + ws.iter().map(|(s, ..)| s.len()).max().unwrap_or(0) > DEEP {
                continue;
            }
            let mut hs: Vec<(Vec<(Pl, Option<usize>)>, Vec<(Pl, Option<usize>)>)> = Vec::new();
            scratch.reserve(&mut hs, ws.len())?;
            for (steps, kind, is_borrow) in ws {
                let mut wp = p.clone();
                wp.steps.extend(steps.iter().copied());
                let seed = if *is_borrow {
                    held(n, fills, &[wp], scratch)?
                } else {
                    vec![(wp, None)]
                };
                let full = coarsen_tagged(reaches_tagged(
                    &n.addrs, origins, slots, fills, &seed, false, scratch,
                )?);
                let writable = if *kind == Word::Mut {
                    coarsen_tagged(reaches_tagged(
                        &n.addrs, origins, slots, fills, &seed, true, scratch,
                    )?)
                } else {
                    Vec::new()
                };
                hs.push((writable, full));
            }
            let check_pair = |si: &Steps,
                              sj: &Steps,
                              left: &[(Pl, Option<usize>)],
                              right: &[(Pl, Option<usize>)]|
             -> Result<(), Error> {
                for (q, x) in left {
                    for (r, y) in right {
                        scratch.check()?;
                        let kept = x.is_some() && x == y && x.is_some_and(|k| fills.puts[k].2);
                        refuse(!overlap(q, r) || kept, Kind::MutOverlapsArgument, || {
                            format!(
                                "{}: the row's borrow words {si:?} and {sj:?} may point at one place",
                                what()
                            )
                        })
                        .map_err(|r| Error::Own(r.in_block(bi)))?;
                    }
                }
                Ok(())
            };
            for (i, (si, ki, _)) in ws.iter().enumerate() {
                for (j, (sj, kj, _)) in ws.iter().enumerate().skip(i + 1) {
                    let cases = si
                        .iter()
                        .zip(sj)
                        .find(|(x, y)| x != y)
                        .is_some_and(|(x, y)| x.0 == 1 && y.0 == 1 && x.1 != y.1);
                    if *ki == Word::View && *kj == Word::View || cases {
                        continue;
                    }
                    if *ki == Word::Mut {
                        check_pair(si, sj, &hs[i].0, &hs[j].1)?;
                    }
                    if *kj == Word::Mut {
                        check_pair(sj, si, &hs[j].0, &hs[i].1)?;
                    }
                }
            }
        }
        Ok::<(), Error>(())
    };
    let row = |v: ValueId| match b.values[v.index()] {
        Ty::Ptr(pt) => match m.pointees.get(pt.index()) {
            Some(Pointee::Place(PlaceTy::Declared(t))) => Some(*t),
            _ => None,
        },
        _ => None,
    };
    for (bi, k) in b.blocks.iter().enumerate() {
        let mut out: Vec<Arg> = Vec::new();
        for i in k.insts.get(&b.insts).unwrap_or_default() {
            match *i {
                Inst::Call { call } => {
                    let site = &b.calls[call.index()];
                    let args = site.args.get(&b.pools.args).unwrap_or_default();
                    scratch.reserve(&mut out, args.len() + 1)?;
                    if let Callee::Closure(c) = site.callee {
                        out.push(Arg::Address(c));
                    }
                    out.extend_from_slice(args);
                }
                Inst::Closure { env: v, .. } | Inst::Store { value: v, .. } => {
                    scratch.reserve(&mut out, 1)?;
                    out.push(Arg::Value(v));
                }
                _ => {}
            }
        }
        let results = match &b.terminators[bi] {
            Terminator::Return(vs) => vs.get(&b.pools.values).unwrap_or_default(),
            Terminator::Propagate => &[],
            _ => &[],
        };
        if matches!(
            b.terminators[bi],
            Terminator::Return(_) | Terminator::Propagate
        ) {
            scratch.reserve(&mut out, results.len() + entry.len())?;
            out.extend(results.iter().chain(entry).map(|&v| Arg::Value(v)));
        }
        for arg in out {
            match arg {
                Arg::Value(v) => {
                    if let Some(t) = row(v) {
                        leaves(bi, &|| format!("v{}", v.0), &n.vals[v.index()], t)?;
                    }
                }
                Arg::Address(a) => {
                    if let PlaceTy::Declared(t) = b.addresses[a.index()].ty {
                        leaves(bi, &|| format!("a{}", a.0), &n.addrs[a.index()], t)?;
                    }
                }
            }
        }
    }
    Ok(())
}
