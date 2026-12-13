use super::*;

pub(super) struct Shape<'a> {
    pub(super) b: &'a Body,
    pub(super) defs: Vec<Def>,
    pub(super) locs: Vec<Option<Loc>>,
}

pub(super) fn shape<'a>(m: &Module, f: &'a Function) -> Option<Shape<'a>> {
    Some(body_shape(m, f, f.body.as_ref()?))
}

pub(super) fn body_shape<'a>(m: &Module, f: &Function, b: &'a Body) -> Shape<'a> {
    let sig = &m.signatures[f.signature.index()];
    let mut defs = vec![Def::Other; b.values.len()];
    for inst in &b.insts {
        match *inst {
            Inst::Const { result, bits } => defs[result.index()] = Def::Const(bits),
            Inst::Alloc { result, .. } => defs[result.index()] = Def::Fresh,
            Inst::Grow {
                result, carrier, ..
            } => defs[result.index()] = Def::Grown(carrier),
            Inst::Pointer { result, address } => defs[result.index()] = Def::Pointer(address),
            Inst::Read {
                result, address, ..
            } if matches!(b.values[result.index()], Ty::Ptr(_)) => {
                defs[result.index()] = Def::Read(address)
            }
            _ => {}
        }
    }
    let reentered = b.edges.iter().any(|e| e.target.index() == 0);
    if !reentered && let Some(entry) = b.blocks.first() {
        let values = entry.params.get(&b.pools.values).unwrap_or(&[]);
        let skip = usize::from(sig.dest.is_some());
        for (i, (p, v)) in sig.params.iter().zip(values.iter().skip(skip)).enumerate() {
            if let Param::Address {
                place: PlaceTy::Declared(ty),
                loan: Loan::Mut | Loan::Take | Loan::View,
            } = *p
                && carrier(m, ty)
            {
                defs[v.index()] = Def::Root(Root::Param(i as u32));
            }
        }
    }
    let mut d = Derive {
        m,
        b,
        defs,
        memo: vec![Memo::Todo; b.addresses.len()],
    };
    let locs: Vec<Option<Loc>> = (0..b.addresses.len())
        .map(|a| d.loc(AddressId(a as u32)))
        .collect();
    Shape {
        b,
        defs: d.defs,
        locs,
    }
}
