use crate::*;

pub fn entry_params(m: &Module, s: &Signature) -> Vec<Ty> {
    let place_ptr = |place: PlaceTy| {
        let pt = m
            .pointees
            .iter()
            .position(|p| *p == Pointee::Place(place))
            .map_or(PtRef(u32::MAX), |i| PtRef(i as u32));
        Ty::Ptr(pt)
    };
    s.dest
        .map(|t| place_ptr(PlaceTy::Declared(t)))
        .into_iter()
        .chain(s.params.iter().map(|p| p.word(&place_ptr)))
        .collect()
}

pub fn entry_params_mut(m: &mut Module, s: &Signature) -> Vec<Ty> {
    let mut out = Vec::with_capacity(usize::from(s.dest.is_some()) + s.params.len());
    if let Some(t) = s.dest {
        out.push(Ty::Ptr(
            m.intern_pointee(Pointee::Place(PlaceTy::Declared(t))),
        ));
    }
    for p in &s.params {
        out.push(p.word(|place| Ty::Ptr(m.intern_pointee(Pointee::Place(place)))));
    }
    out
}
