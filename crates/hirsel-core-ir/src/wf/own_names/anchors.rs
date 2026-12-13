use super::*;

pub(in crate::wf) fn anchors(m: &Module, s: &Signature, specialized: bool) -> Result<(), Refusal> {
    let borrows = s
        .results
        .iter()
        .filter(|r| matches!(r, Result_::Borrow(_)))
        .count();
    let held = s.anchors.iter().any(|a| a.into == Held::Result);
    let lone = specialized && matches!(s.results.as_slice(), [Result_::Borrow(_)]);
    refuse(
        !held || s.dest.is_some() || lone,
        Kind::AnchorsNoDest,
        || "anchors a result with no dest".into(),
    )?;
    refuse(
        borrows == 0 || lone && s.dest.is_none() && held,
        Kind::AnchorsNoDest,
        || "a borrowed result is not the anchored lone result of a specialized signature".into(),
    )?;
    refuse(
        s.anchors.windows(2).all(|w| w[0] < w[1]),
        Kind::AnchorsNotAscending,
        || "anchors are not ascending".into(),
    )?;
    for k in &s.anchors {
        let from = k.from.parameter();
        let param = s.params.get(from as usize);
        match k.from {
            KeptFrom::Place(_) | KeptFrom::RegionOf(_) => refuse(
                matches!(param, Some(Param::Address { .. })),
                Kind::AnchorNotAddress,
                || format!("anchor {from} is not an address parameter"),
            )?,
            KeptFrom::Region(_) => refuse(
                matches!(param, Some(Param::Borrow { pt, loan: Loan::View } | Param::Address { place: PlaceTy::Value(Ty::Ptr(pt)), loan: Loan::Mut })
                    if m.pointees.get(pt.index()) == Some(&Pointee::Token(TokenKind::Region))),
                Kind::BorrowEscape,
                || format!("anchor {from} is not a borrowed region token"),
            )?,
        }
        if !k.fields.is_empty() {
            let mut row = match k.into {
                Held::Result => s.dest,
                Held::Param(i) | Held::Input(i) => match s.params.get(i as usize) {
                    Some(Param::Address {
                        place: PlaceTy::Declared(t),
                        ..
                    }) => Some(*t),
                    _ => None,
                },
            };
            let mut valid = matches!(k.from, KeptFrom::Region(_));
            for &index in &k.fields {
                let field = row
                    .and_then(|t| m.types.get(t.index()))
                    .and_then(|r| r.fields(None))
                    .and_then(|fs| fs.get(index as usize));
                valid &= field.is_some();
                row = field.and_then(|f| match f.ty {
                    hirsel_core_layout::FieldTy::Inline(t) => Some(TypeId(t.0)),
                    _ => None,
                });
            }
            refuse(valid, Kind::BorrowEscape, || {
                "region anchor has an invalid output field path".into()
            })?;
        }
        if let Held::Input(i) = k.into {
            refuse(
                matches!(k.from, KeptFrom::Region(_))
                    && i != from
                    && matches!(
                        s.params.get(i as usize),
                        Some(Param::Address { .. } | Param::Borrow { .. } | Param::Own(_))
                    ),
                Kind::BorrowEscape,
                || "region input must bind a distinct place to its region witness".into(),
            )?;
        }
        if let Held::Param(into) = k.into {
            refuse(
                into != from
                    && matches!(
                        s.params.get(into as usize),
                        Some(Param::Address {
                            loan: Loan::Mut,
                            ..
                        })
                    ),
                Kind::AnchorNotAddress,
                || format!("anchor {from} is kept by {into}, not another mut address parameter"),
            )?;
        }
    }
    Ok(())
}
