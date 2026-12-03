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
        for param in &mut sig.params {
            if let Param::Address {
                place: PlaceTy::Declared(id),
                ..
            } = param
            {
                *id = self.signature_type(*id);
            }
        }
        sig.dest = sig.dest.map(|id| self.signature_type(id));
        let abi = self.signature_abis.get(&old).cloned().unwrap_or_default();
        let plan = scalar_abi::Plan::signature(self.module, &mut sig, &abi);
        self.plans.insert(old, plan);
        let row = self.module.signatures.iter().position(|old| *old == sig);
        if let Some(row) = row {
            let id = SigId(row as u32);
            self.signatures.insert(old, id);
            return id;
        }
        let id = SigId(self.module.signatures.len() as u32);
        self.module.signatures.push(sig);
        self.signatures.insert(old, id);
        id
    }
}
