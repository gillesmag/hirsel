use super::*;

impl Substitution<'_> {
    fn signature_type(&mut self, old: TypeId) -> TypeId {
        let mut ty = self.ty(old);
        while let Some(target) = crate::layout::view_target(&self.module.types[ty.index()]) {
            ty = TypeId(target.0);
        }
        ty
    }
    pub(super) fn signature(&mut self, old: SigId) -> SigId {
        if let Some(&id) = self.signatures.get(&old) {
            return id;
        }
        let mut sig = self.module.signatures[old.index()].clone();
        self.remap_signature_parts(&mut sig);
        let abi = self.signature_abis.get(&old).cloned().unwrap_or_default();
        let plan = scalar_abi::Plan::signature(self.module, &mut sig, &abi);
        self.plans.insert(old, plan);
        let id = self.intern_signature(sig);
        self.signatures.insert(old, id);
        id
    }
    pub(super) fn raw_signature(&mut self, old: SigId) -> SigId {
        let mut sig = self.module.signatures[old.index()].clone();
        for param in &mut sig.params {
            match param {
                Param::Value(t) => self.ty_val(t),
                Param::Address { place, .. } => self.place(place),
            }
        }
        for r in &mut sig.results {
            self.ty_val(r);
        }
        sig.dest = sig.dest.map(|id| self.ty(id));
        self.intern_signature(sig)
    }
    fn remap_signature_parts(&mut self, sig: &mut Signature) {
        for param in &mut sig.params {
            match param {
                Param::Value(t) => self.ty_val(t),
                Param::Address { place, .. } => match place {
                    PlaceTy::Declared(id) => *id = self.signature_type(*id),
                    PlaceTy::Value(t) => self.ty_val(t),
                },
            }
        }
        for r in &mut sig.results {
            self.ty_val(r);
        }
        sig.dest = sig.dest.map(|id| self.signature_type(id));
    }
    pub(super) fn intern_signature(&mut self, sig: Signature) -> SigId {
        if let Some(row) = self.module.signatures.iter().position(|old| *old == sig) {
            return SigId(row as u32);
        }
        let id = SigId(self.module.signatures.len() as u32);
        self.module.signatures.push(sig);
        id
    }
}
