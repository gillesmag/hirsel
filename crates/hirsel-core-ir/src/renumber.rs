//! Rewrite a module's rows into another table's numbering: every index a
//! signature, shape, static or body holds into the module's tables. Body-local
//! values, blocks, slots, addresses and pool ranges keep their numbering.
use crate::*;

/// Where each row of one module is in another's tables.
pub trait Renumber {
    fn ty(&mut self, ty: TypeId) -> TypeId;
    fn signature(&mut self, signature: SigId) -> SigId;
    fn function(&mut self, function: FuncId) -> FuncId;
    fn data(&mut self, data: StaticId) -> StaticId;
    fn item(&mut self, item: ItemId) -> ItemId;

    fn row(&mut self, row: TypeRef) -> TypeRef {
        TypeRef(self.ty(TypeId(row.0)).0)
    }
}

pub fn place(map: &mut impl Renumber, ty: &mut PlaceTy) {
    if let PlaceTy::Declared(t) = ty {
        *t = map.ty(*t);
    }
}

pub fn signature(map: &mut impl Renumber, signature: &mut Signature) {
    for p in &mut signature.params {
        if let Param::Address { place: ty, .. } = p {
            place(map, ty);
        }
    }
    signature.dest = signature.dest.map(|t| map.ty(t));
}

struct RenumberRefs<'a, M>(&'a mut M);
impl<M: Renumber> hirsel_core_layout::RefMap for RenumberRefs<'_, M> {
    fn ty(&mut self, ty: TypeRef) -> TypeRef {
        self.0.row(ty)
    }
    fn sig(&mut self, sig: hirsel_core_layout::SigRef) -> hirsel_core_layout::SigRef {
        hirsel_core_layout::SigRef(self.0.signature(SigId(sig.0)).0)
    }
}

/// The rows a shape names, then its hooks.
pub fn shape(map: &mut impl Renumber, shape: &mut Shape) {
    shape.map_refs(&mut RenumberRefs(map));
    for hook in [
        &mut shape.finalizer,
        &mut shape.clone,
        &mut shape.codec,
        &mut shape.key_codec,
    ] {
        *hook = hook.map(|f| FuncRef(map.function(FuncId(f.0)).0));
    }
}

pub fn data(map: &mut impl Renumber, data: &mut Static) {
    match data {
        Static::Bytes { .. } => {}
        Static::Aggregate { ty, .. } => *ty = map.ty(*ty),
        Static::Computed { ty, .. } => ty.map_refs(&mut RenumberRefs(map)),
    }
}

pub fn instance(map: &mut impl Renumber, key: &mut InstanceKey) {
    for t in &mut key.arguments {
        *t = map.ty(*t);
    }
}

fn anchor(map: &mut impl Renumber, anchor: &mut Option<Anchor>) {
    if let Some(a) = anchor {
        a.item = map.item(a.item);
    }
}

pub fn body(map: &mut impl Renumber, body: &mut Body) {
    for ty in &mut body.slots {
        place(map, ty);
    }
    for address in &mut body.addresses {
        place(map, &mut address.ty);
    }
    for block in &mut body.blocks {
        anchor(map, &mut block.anchor);
    }
    for a in &mut body.inst_anchors {
        anchor(map, a);
    }
    for anchor in body.debug.anchors_mut() {
        anchor.item = map.item(anchor.item);
    }
    for inst in &mut body.insts {
        match inst {
            Inst::LayoutConst { query, .. } => query.map_refs(&mut RenumberRefs(map)),
            Inst::ReadStatic { data, .. } => *data = map.data(*data),
            Inst::FunctionRef { function, .. } => *function = map.function(*function),
            Inst::DescriptorRef {
                function,
                identity,
                spawn,
                ..
            } => {
                *function = map.function(*function);
                *identity = map.data(*identity);
                if let Some(spawn) = spawn {
                    spawn.x = map.ty(spawn.x);
                    spawn.r = map.ty(spawn.r);
                }
            }
            Inst::Drop { ty, .. } | Inst::Release { ty, .. } | Inst::CompactWidth { ty, .. } => {
                *ty = map.ty(*ty)
            }
            Inst::Mark { ty, .. } | Inst::Unmark { ty, .. } => place(map, ty),
            Inst::Alloc {
                kind: AllocKind::Own { edge },
                ..
            } => std::sync::Arc::make_mut(edge).map_refs(&mut RenumberRefs(map)),
            Inst::Alloc {
                kind: AllocKind::Environment { ty } | AllocKind::Resource { ty, .. },
                ..
            } => *ty = map.row(*ty),
            _ => {}
        }
    }
    for root in &mut body.compact_roots {
        root.ty = map.ty(root.ty);
    }
    for call in &mut body.calls {
        call.signature = map.signature(call.signature);
        match &mut call.callee {
            Callee::Direct(f) => *f = map.function(*f),
            Callee::Runtime(op) => op.map_types(|ty| map.ty(ty)),
            Callee::Indirect(_) | Callee::PackExport(_) => {}
        }
    }
}
