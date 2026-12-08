use super::*;

impl Facts {
    /// The unique mutable carrier whose address is returned unchanged on every
    /// success, when no other use observes its place. A word caller can rebuild
    /// that address after copying the carrier back, including across a cold call.
    pub fn returned_carrier(&self, m: &Module, function: FuncId, body: &Body) -> Option<usize> {
        let f = &m.functions[function.index()];
        let sig = &m.signatures[f.signature.index()];
        if !matches!(sig.results.as_slice(), [Ty::Ptr(_)])
            || sig.anchors.is_empty()
            || sig.dest.is_some()
        {
            return None;
        }
        let s = body_shape(m, f, body);
        if !s.b.parked_returns.is_empty() {
            return None;
        }
        let mut identity = None;
        for term in &s.b.terminators {
            let Terminator::Return(values) = term else {
                continue;
            };
            let &[value] = values.get(&s.b.pools.values)? else {
                return None;
            };
            let param = match s.defs[value.index()] {
                Def::Root(Root::Param(i)) => i,
                Def::Pointer(a) => {
                    let Some(Loc::Carrier(Root::Param(i), 0)) = s.locs[a.index()] else {
                        return None;
                    };
                    i
                }
                _ => return None,
            };
            if identity.replace(param).is_some_and(|p| p != param) {
                return None;
            }
        }
        let i = identity?;
        if !sig.anchors.contains(&i)
            || !matches!(
                sig.params.get(i as usize),
                Some(Param::Address {
                    loan: Loan::Mut,
                    ..
                })
            )
        {
            return None;
        }
        let (_, blind) = Seal::new(m, s.b, &s.defs, &s.locs, self).facts(sig.params.len(), false);
        blind[i as usize].then_some(i as usize)
    }
}
