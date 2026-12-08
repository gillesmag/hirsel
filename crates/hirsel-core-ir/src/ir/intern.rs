//! Canonical table interning for producers.
use super::*;
use hirsel_core_layout::{PtRef, RefMap, SigRef, TypeRef};

struct TableRemap<'a> {
    sigs: &'a [SigId],
    pts: &'a [PtId],
}

impl RefMap for TableRemap<'_> {
    fn ty(&mut self, ty: TypeRef) -> TypeRef {
        ty
    }
    fn sig(&mut self, sig: SigRef) -> SigRef {
        self.sigs.get(sig.index()).map_or(sig, |&id| SigRef(id.0))
    }
    fn pointee(&mut self, pt: PtRef) -> PtRef {
        self.pts.get(pt.index()).copied().unwrap_or(pt)
    }
}

fn remap_ty(ty: &mut Ty, pts: &[PtId]) {
    if let Ty::Ptr(pt) = ty
        && let Some(&mapped) = pts.get(pt.index())
    {
        *pt = mapped;
    }
}

fn remap_place_ty(place: &mut PlaceTy, pts: &[PtId]) {
    if let PlaceTy::Value(ty) = place {
        remap_ty(ty, pts);
    }
}

fn remap_signature(sig: &mut Signature, pts: &[PtId]) {
    for p in &mut sig.params {
        match p {
            Param::Value(ty) => remap_ty(ty, pts),
            Param::Address { place, .. } => remap_place_ty(place, pts),
        }
    }
    for r in &mut sig.results {
        remap_ty(r, pts);
    }
}

impl Module {
    /// Intern a pointee row in first-occurrence order.
    pub fn intern_pointee(&mut self, pointee: Pointee) -> PtId {
        if let Some(i) = self.pointees.iter().position(|p| *p == pointee) {
            return PtRef(i as u32);
        }
        let id = PtRef(self.pointees.len() as u32);
        self.pointees.push(pointee);
        id
    }

    /// Intern a signature row in first-occurrence order.
    pub fn intern_signature(&mut self, signature: Signature) -> SigId {
        if let Some(i) = self.signatures.iter().position(|s| *s == signature) {
            return SigId(i as u32);
        }
        let id = SigId(self.signatures.len() as u32);
        self.signatures.push(signature);
        id
    }

    /// Merge equal signature and pointee rows in first-occurrence order and rewrite every
    /// reference in the module's rows, statics, pointees, signatures, functions and bodies.
    pub fn intern(&mut self) {
        if self.signatures.len() <= 1 && self.pointees.len() <= 1 {
            return;
        }
        loop {
            let mut sig_map: HashMap<Signature, SigId> =
                HashMap::with_capacity(self.signatures.len());
            let mut sig_remap = Vec::with_capacity(self.signatures.len());
            let mut unique_sigs = Vec::with_capacity(self.signatures.len());
            let mut changed = false;
            for (i, sig) in self.signatures.drain(..).enumerate() {
                if let Some(&id) = sig_map.get(&sig) {
                    sig_remap.push(id);
                    changed = true;
                } else {
                    let id = SigId(unique_sigs.len() as u32);
                    if id.index() != i {
                        changed = true;
                    }
                    sig_map.insert(sig.clone(), id);
                    unique_sigs.push(sig);
                    sig_remap.push(id);
                }
            }
            self.signatures = unique_sigs;

            let mut pt_map: HashMap<Pointee, PtId> = HashMap::with_capacity(self.pointees.len());
            let mut pt_remap = Vec::with_capacity(self.pointees.len());
            let mut unique_pts = Vec::with_capacity(self.pointees.len());
            for (i, pt) in self.pointees.drain(..).enumerate() {
                if let Some(&id) = pt_map.get(&pt) {
                    pt_remap.push(id);
                    changed = true;
                } else {
                    let id = PtRef(unique_pts.len() as u32);
                    if id.index() != i {
                        changed = true;
                    }
                    pt_map.insert(pt.clone(), id);
                    unique_pts.push(pt);
                    pt_remap.push(id);
                }
            }
            self.pointees = unique_pts;

            if !changed {
                break;
            }
            let mut remap = TableRemap {
                sigs: &sig_remap,
                pts: &pt_remap,
            };
            for sig in &mut self.signatures {
                remap_signature(sig, &pt_remap);
            }
            for pt in &mut self.pointees {
                pt.map_refs(&mut remap);
            }
            for row in &mut self.types {
                std::sync::Arc::make_mut(row).map_refs(&mut remap);
            }
            for data in &mut self.statics {
                if let Static::Computed { ty, .. } = data {
                    ty.map_refs(&mut remap);
                }
            }
            for func in &mut self.functions {
                if let Some(&id) = sig_remap.get(func.signature.index()) {
                    func.signature = id;
                }
                if let Some(body) = &mut func.body {
                    for ty in &mut body.values {
                        remap_ty(ty, &pt_remap);
                    }
                    for slot in &mut body.slots {
                        remap_place_ty(slot, &pt_remap);
                    }
                    for addr in &mut body.addresses {
                        remap_place_ty(&mut addr.ty, &pt_remap);
                    }
                    for call in &mut body.calls {
                        if let Some(&id) = sig_remap.get(call.signature.index()) {
                            call.signature = id;
                        }
                    }
                    for inst in &mut body.insts {
                        match inst {
                            Inst::LayoutConst { query, .. } => {
                                query.map_refs(&mut remap);
                            }
                            Inst::Alloc {
                                kind: AllocKind::Own { edge },
                                ..
                            } => {
                                std::sync::Arc::make_mut(edge).map_refs(&mut remap);
                            }
                            Inst::Mark { ty, .. } | Inst::Unmark { ty, .. } => {
                                remap_place_ty(ty, &pt_remap);
                            }
                            _ => {}
                        }
                    }
                }
            }
        }
    }
}
