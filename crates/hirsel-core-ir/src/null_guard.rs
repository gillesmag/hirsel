use crate::{AddressBase, AddressId, Body, Inst, Module, Param, Signature, Ty};

#[derive(Clone, Debug, Default)]
pub struct NullGuard {
    bases: Vec<bool>,
}

impl NullGuard {
    pub fn new(module: &Module, body: &Body, sig: &Signature) -> Self {
        let mut address_value = vec![false; body.values.len()];
        if let Some(entry) = body.blocks.first() {
            let values = entry.params.get(&body.pools.values).unwrap_or(&[]);
            let skip = usize::from(sig.dest.is_some());
            if skip == 1
                && let Some(dest) = values.first()
            {
                address_value[dest.index()] = true;
            }
            for (param, v) in sig.params.iter().zip(values.iter().skip(skip)) {
                if matches!(param, Param::Address { .. }) {
                    address_value[v.index()] = true;
                }
            }
        }
        for inst in &body.insts {
            if let Inst::Pointer { result, .. } = *inst {
                address_value[result.index()] = true;
            }
        }
        let bases = body
            .addresses
            .iter()
            .map(|info| {
                let AddressBase::Value(v) = info.base else {
                    return false;
                };
                if address_value[v.index()] {
                    return false;
                }
                let Some(Ty::Ptr(pt)) = body.values.get(v.index()).copied() else {
                    return false;
                };
                module
                    .pointees
                    .get(pt.index())
                    .is_some_and(|p| p.is_guarded_origin())
            })
            .collect();
        NullGuard { bases }
    }

    pub fn base(&self, a: AddressId) -> bool {
        self.bases[a.index()]
    }
}
