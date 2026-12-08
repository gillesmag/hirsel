//! Canonical table interning for producers.
use super::*;
use hirsel_core_layout::{RefMap, SigRef, TypeRef};

impl Module {
    /// Merge equal signature rows in first-occurrence order and rewrite every
    /// reference in the module's rows, statics, functions and bodies.
    pub fn intern(&mut self) {
        if self.signatures.len() <= 1 {
            return;
        }
        let mut map: HashMap<Signature, SigId> = HashMap::with_capacity(self.signatures.len());
        let mut remap = Vec::with_capacity(self.signatures.len());
        let mut unique = Vec::with_capacity(self.signatures.len());
        let mut changed = false;
        for (i, sig) in self.signatures.drain(..).enumerate() {
            if let Some(&id) = map.get(&sig) {
                remap.push(id);
                changed = true;
            } else {
                let id = SigId(unique.len() as u32);
                if id.index() != i {
                    changed = true;
                }
                map.insert(sig.clone(), id);
                unique.push(sig);
                remap.push(id);
            }
        }
        self.signatures = unique;
        if !changed {
            return;
        }
        struct SigRemap<'a>(&'a [SigId]);
        impl RefMap for SigRemap<'_> {
            fn ty(&mut self, ty: TypeRef) -> TypeRef {
                ty
            }
            fn sig(&mut self, sig: SigRef) -> SigRef {
                self.0.get(sig.index()).map_or(sig, |&id| SigRef(id.0))
            }
        }
        let mut sig_remap = SigRemap(&remap);
        for row in &mut self.types {
            if row.names_sig() {
                std::sync::Arc::make_mut(row).map_refs(&mut sig_remap);
            }
        }
        for data in &mut self.statics {
            if let Static::Computed { ty, .. } = data {
                ty.map_refs(&mut sig_remap);
            }
        }
        for func in &mut self.functions {
            if let Some(&id) = remap.get(func.signature.index()) {
                func.signature = id;
            }
            if let Some(body) = &mut func.body {
                for call in &mut body.calls {
                    if let Some(&id) = remap.get(call.signature.index()) {
                        call.signature = id;
                    }
                }
                for inst in &mut body.insts {
                    match inst {
                        Inst::LayoutConst { query, .. } => {
                            query.map_refs(&mut sig_remap);
                        }
                        Inst::Alloc {
                            kind: AllocKind::Own { edge },
                            ..
                        } if edge.names_sig() => {
                            std::sync::Arc::make_mut(edge).map_refs(&mut sig_remap);
                        }
                        _ => {}
                    }
                }
            }
        }
    }
}
