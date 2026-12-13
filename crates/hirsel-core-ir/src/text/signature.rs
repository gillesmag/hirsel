use super::{Line, R, list, loan_word, place, ty};
use crate::ir::*;

pub(super) fn print(s: &Signature) -> (String, String, String) {
    let params = list(&s.params, |p| match p {
        Param::Value(t) => ty(*t).into(),
        Param::Address { place: p, loan } => format!("&{} {}", loan_word(*loan), place(*p)),
        Param::Own(pt) => format!("own p{}", pt.0),
        Param::Borrow { pt, loan } => format!("borrow {} p{}", loan_word(*loan), pt.0),
    });
    let results = if s.never {
        "never".into()
    } else {
        format!(
            "({})",
            list(&s.results, |r| match r {
                Result_::Value(t) => ty(*t).into(),
                Result_::Own(pt) => format!("own p{}", pt.0),
                Result_::Borrow(pt) => format!("borrow p{}", pt.0),
            })
        )
    };
    let from: Vec<_> = s.result_anchors().collect();
    let held = list(&from, |k| k.to_string());
    let mut dest = match (s.dest, from.is_empty()) {
        (None, true) => String::new(),
        (None, false) => format!(" in ({held})"),
        (Some(t), true) => format!(" dest t{}", t.0),
        (Some(t), false) => format!(" dest view t{} in ({held})", t.0),
    };
    let keeps: Vec<_> = s
        .anchors
        .iter()
        .filter_map(|a| {
            let mut into = match a.into {
                Held::Param(k) => k.to_string(),
                Held::Input(k) => format!("input {k}"),
                Held::Result if matches!(a.from, KeptFrom::Place(_)) => return None,
                Held::Result => "result".into(),
            };
            for f in &a.fields {
                into.push_str(&format!(" field {f}"));
            }
            Some(match a.from {
                KeptFrom::Place(j) => format!("{into} from {j}"),
                KeptFrom::Region(j) => format!("{into} from region {j}"),
                KeptFrom::RegionOf(j) => format!("{into} from regions {j}"),
            })
        })
        .collect();
    if !keeps.is_empty() {
        dest += &format!(" keep ({})", keeps.join(", "));
    }
    (params, results, dest)
}

impl Line<'_> {
    pub(super) fn signature(&mut self) -> R<Signature> {
        let l = self;
        let params = l.seq("(", ")", |l| {
            if l.eat("&") {
                let loan = if l.eat("mut") {
                    Loan::Mut
                } else if l.eat("view") {
                    Loan::View
                } else if l.eat("take") {
                    Loan::Take
                } else {
                    return Err("expected `mut`, `view` or `take` after `&`".into());
                };
                Ok(Param::Address {
                    place: l.place()?,
                    loan,
                })
            } else if l.eat("own") {
                Ok(Param::Own(l.ptr_ref()?))
            } else if l.eat("borrow") {
                let loan = if l.eat("mut") {
                    Loan::Mut
                } else if l.eat("view") {
                    Loan::View
                } else {
                    return Err("expected `mut` or `view` after `borrow`".into());
                };
                Ok(Param::Borrow {
                    pt: l.ptr_ref()?,
                    loan,
                })
            } else {
                Ok(Param::Value(l.ty()?))
            }
        })?;
        l.expect("->")?;
        let never = l.eat("never");
        let results = if never {
            Vec::new()
        } else {
            l.seq("(", ")", |l| {
                if l.eat("own") {
                    Ok(Result_::Own(l.ptr_ref()?))
                } else if l.eat("borrow") {
                    Ok(Result_::Borrow(l.ptr_ref()?))
                } else {
                    Ok(Result_::Value(l.ty()?))
                }
            })?
        };
        let anchor = |l: &mut Line<'_>| -> R<u32> {
            let k = l.next()?;
            k.parse().map_err(|_| format!("bad anchor `{k}`"))
        };
        let mut anchors = Vec::new();
        let held = |l: &mut Line<'_>, anchors: &mut Vec<Kept>| -> R<()> {
            l.expect("in")?;
            for from in l.seq("(", ")", anchor)? {
                anchors.push(Kept {
                    fields: vec![],
                    into: Held::Result,
                    from: KeptFrom::Place(from),
                });
            }
            Ok(())
        };
        let dest = if l.eat("dest") {
            let view = l.eat("view");
            let dest = Some(TypeId(l.id('t')?));
            if view {
                held(&mut *l, &mut anchors)?;
            }
            dest
        } else {
            if l.peek() == Some("in") {
                held(&mut *l, &mut anchors)?;
            }
            None
        };
        if l.eat("keep") {
            anchors.extend(l.seq("(", ")", |l| {
                let into = if l.eat("input") {
                    Held::Input(anchor(l)?)
                } else if l.eat("result") {
                    Held::Result
                } else {
                    Held::Param(anchor(l)?)
                };
                let mut fields = Vec::new();
                while l.eat("field") {
                    fields.push(anchor(l)?);
                }
                l.expect("from")?;
                let from = if l.eat("region") {
                    KeptFrom::Region(anchor(l)?)
                } else if l.eat("regions") {
                    KeptFrom::RegionOf(anchor(l)?)
                } else {
                    KeptFrom::Place(anchor(l)?)
                };
                Ok(Kept { into, from, fields })
            })?);
        }
        Ok(Signature {
            params,
            results,
            dest,
            anchors,
            never,
        })
    }
}
